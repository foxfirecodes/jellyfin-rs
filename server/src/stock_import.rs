mod source;

use crate::{
    catalog::{Catalog, Item, Kind, Library, LibraryRoot, Video},
    files::Source,
    store::{self, Account, Store, Watch},
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use source::{Stock, StockRoot, StockVideo, StockWatch};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::File,
    io::{self, BufReader, Write},
    path::{Path, PathBuf},
    sync::Arc,
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Mapping {
    roots: Vec<RootMapping>,
    users: Vec<UserMapping>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RootMapping {
    stock: PathBuf,
    rust: PathBuf,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UserMapping {
    stock: String,
    rust: String,
}

struct Root<'a> {
    stock: &'a StockRoot,
    rust: &'a LibraryRoot,
    library: &'a Item,
    available: bool,
}

#[derive(Serialize)]
struct RootPlan<'a> {
    stock: &'a Path,
    stock_library: &'a str,
    rust: &'a Path,
    rust_library: &'a str,
    rust_library_id: &'a str,
    rust_available: bool,
}

#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
enum Reason {
    ConflictingStockRows,
    InvalidStockWatchState,
    RetainedStockRow,
    UnsupportedStockItem,
    MissingStockItem,
    UnsupportedStockPath,
    OutsideMappedRoots,
    DifferentLibraryType,
    StockVersionGroup,
    DuplicateStockPath,
    RustAccessDenied,
    RustRootUnavailable,
    RustFileUnavailable,
    UnindexedRustFile,
    DuplicateRustPath,
    StaleRustIndex,
    DifferentFileSize,
    RustVersionGroup,
    ResumeOutsideRuntime,
    MultipleStockItemsForRustItem,
    ExistingRustState,
}

#[derive(Serialize)]
struct Skipped {
    stock_item_id: String,
    stock_path: Option<PathBuf>,
    rust_item_id: Option<String>,
    reason: Reason,
}

#[derive(Serialize)]
struct UserPlan<'a> {
    stock: &'a str,
    rust: &'a str,
    rust_user_id: &'a str,
    to_insert: usize,
    already_matches: usize,
    identical_alias_rows: usize,
    skipped_counts: BTreeMap<Reason, usize>,
    skipped: Vec<Skipped>,
}

impl UserPlan<'_> {
    fn skip(&mut self, id: &str, path: Option<&Path>, target: Option<&str>, reason: Reason) {
        *self.skipped_counts.entry(reason).or_default() += 1;
        self.skipped.push(Skipped {
            stock_item_id: id.to_owned(),
            stock_path: path.map(Path::to_path_buf),
            rust_item_id: target.map(str::to_owned),
            reason,
        });
    }
}

#[derive(Serialize)]
struct Report<'a> {
    roots: Vec<RootPlan<'a>>,
    users: Vec<UserPlan<'a>>,
    to_insert: usize,
    inserted: Option<usize>,
}

struct Change<'a> {
    user: &'a str,
    item: &'a str,
    watch: Watch,
}

struct RustVideo<'a> {
    item: &'a Item,
    video: Arc<Video>,
}

struct RustMedia<'a> {
    paths: BTreeMap<PathBuf, Option<RustVideo<'a>>>,
    version_groups: BTreeSet<&'a str>,
}

impl<'a> RustMedia<'a> {
    fn indexed(catalogue: &'a Catalog) -> Self {
        let mut paths = BTreeMap::new();
        let mut version_groups = BTreeSet::new();
        for item in catalogue.items.values() {
            let Some(video) = item.video() else { continue };
            let Some(file) = video.source.file() else {
                continue;
            };
            if item.alternate_version() {
                version_groups.insert(item.watch_id());
            }
            paths
                .entry(file.path.clone())
                .and_modify(|entry| *entry = None)
                .or_insert(Some(RustVideo { item, video }));
        }
        Self {
            paths,
            version_groups,
        }
    }

    fn matching(
        &self,
        stock: &StockVideo,
        roots: &[Root<'_>],
        account: &Account,
        catalogue: &Catalog,
        watch: &Watch,
    ) -> std::result::Result<&'a Item, Reason> {
        let stock_path = stock
            .path
            .as_deref()
            .filter(|path| absolute_path(path))
            .ok_or(Reason::UnsupportedStockPath)?;
        let (root, relative) = roots
            .iter()
            .find_map(|root| {
                stock_path
                    .strip_prefix(&root.stock.path)
                    .ok()
                    .filter(|relative| !relative.as_os_str().is_empty())
                    .map(|relative| (root, relative))
            })
            .ok_or(Reason::OutsideMappedRoots)?;
        if stock.kind != root.stock.kind {
            return Err(Reason::DifferentLibraryType);
        }
        if !account.libraries.allows(&root.library.id) {
            return Err(Reason::RustAccessDenied);
        }
        if !root.available {
            return Err(Reason::RustRootUnavailable);
        }
        let path = root.rust.path.join(relative);
        let source = Source::open(&path).map_err(|_| Reason::RustFileUnavailable)?;
        let indexed = self
            .paths
            .get(&path)
            .ok_or(Reason::UnindexedRustFile)?
            .as_ref()
            .ok_or(Reason::DuplicateRustPath)?;
        let file = indexed.video.source.file().expect("indexed file");
        if *file != source {
            return Err(Reason::StaleRustIndex);
        }
        source
            .open_file()
            .map_err(|_| Reason::RustFileUnavailable)?;
        if catalogue.root(indexed.item) != root.rust.path
            || !matches!(
                (stock.kind, &indexed.item.kind),
                (Library::Movies, Kind::Movie(_)) | (Library::Shows, Kind::Episode(..))
            )
        {
            return Err(Reason::DifferentLibraryType);
        }
        if self.version_groups.contains(indexed.item.watch_id()) {
            return Err(Reason::RustVersionGroup);
        }
        if stock.size.is_some_and(|size| size != file.size()) {
            return Err(Reason::DifferentFileSize);
        }
        if watch.ticks > 0
            && indexed
                .video
                .duration_ticks()
                .is_none_or(|duration| watch.ticks >= duration)
        {
            return Err(Reason::ResumeOutsideRuntime);
        }
        Ok(indexed.item)
    }
}

pub(crate) fn run(
    source: &Path,
    data: &Path,
    mapping: &Path,
    movies: Option<&Path>,
    shows: Option<&Path>,
    apply: bool,
) -> Result<()> {
    let mapping: Mapping = serde_json::from_reader(BufReader::new(File::open(mapping)?))
        .context("read import mapping")?;
    let data = data
        .canonicalize()
        .context("open existing Rust data directory")?;
    let _lock = store::lock_import(&data, apply)?;
    let target = Store::import_target(&data)?;
    let stock = Stock::open(source)?;
    let catalogue = Catalog::for_stock_import(movies, shows, &target)?;
    let roots = resolve_roots(&mapping.roots, &stock, &catalogue)?;
    let rust_media = RustMedia::indexed(&catalogue);
    let accounts = target.accounts()?;
    let users = resolve_users(&mapping.users, &stock, &accounts)?;
    let mut report = Report {
        roots: roots
            .iter()
            .map(|root| RootPlan {
                stock: &root.stock.path,
                stock_library: &root.stock.name,
                rust: &root.rust.path,
                rust_library: root.library.display_name(),
                rust_library_id: &root.library.id,
                rust_available: root.available,
            })
            .collect(),
        users: Vec::new(),
        to_insert: 0,
        inserted: None,
    };
    let mut changes = Vec::new();
    for (user, stock_id, rust) in users {
        let mut plan = UserPlan {
            stock: &user.stock,
            rust: &rust.name,
            rust_user_id: &rust.id,
            to_insert: 0,
            already_matches: 0,
            identical_alias_rows: 0,
            skipped_counts: BTreeMap::new(),
            skipped: Vec::new(),
        };
        plan_user(
            &mut plan,
            &mut changes,
            &stock,
            &stock_id,
            &target,
            rust,
            &roots,
            &catalogue,
            &rust_media,
        )?;
        report.users.push(plan);
    }
    report.to_insert = changes.len();
    if apply {
        report.inserted =
            Some(target.insert_imported_watch(
                changes.iter().map(|row| (row.user, row.item, &row.watch)),
            )?);
    }
    let mut stdout = io::stdout().lock();
    serde_json::to_writer_pretty(&mut stdout, &report)?;
    writeln!(stdout)?;
    Ok(())
}

fn resolve_roots<'a>(
    mapping: &[RootMapping],
    stock: &'a Stock,
    rust: &'a Catalog,
) -> Result<Vec<Root<'a>>> {
    ensure!(!mapping.is_empty(), "map at least one stock and Rust root");
    let mut roots: Vec<Root<'a>> = Vec::new();
    for row in mapping {
        ensure!(
            absolute_path(&row.stock) && absolute_path(&row.rust),
            "root mappings must use normalized absolute POSIX paths"
        );
        ensure!(
            !roots
                .iter()
                .any(|root| overlaps(&row.stock, &root.stock.path)
                    || overlaps(&row.rust, &root.rust.path)),
            "root mappings must be unique and non-overlapping: {} -> {}",
            row.stock.display(),
            row.rust.display()
        );
        let mut matches = stock.roots.iter().filter(|root| root.path == row.stock);
        let source = matches.next().with_context(|| {
            format!(
                "{} is not a configured stock Movies or Shows root",
                row.stock.display()
            )
        })?;
        ensure!(
            matches.next().is_none(),
            "{} belongs to more than one stock library",
            row.stock.display()
        );
        let (library, target) = rust.libraries().find_map(|item| item.locations().iter()
            .find(|root| root.path == row.rust).map(|root| (item.as_ref(), root)))
            .with_context(|| format!("{} is not a registered Rust root; supply the original --movies or --shows flags for CLI libraries", row.rust.display()))?;
        ensure!(
            matches!(library.kind, Kind::Library(kind, _) if kind == source.kind),
            "mapped stock and Rust libraries must have the same content type: {} -> {}",
            row.stock.display(),
            row.rust.display()
        );
        roots.push(Root {
            stock: source,
            rust: target,
            library,
            available: target.verify().is_ok(),
        });
    }
    Ok(roots)
}

fn overlaps(left: &Path, right: &Path) -> bool {
    left.starts_with(right) || right.starts_with(left)
}

fn absolute_path(path: &Path) -> bool {
    path.to_str().is_some_and(|path| {
        path == "/"
            || path
                .strip_prefix('/')
                .is_some_and(|tail| tail.split('/').all(|part| !matches!(part, "" | "." | "..")))
    })
}

fn resolve_users<'a>(
    mapping: &'a [UserMapping],
    stock: &Stock,
    rust: &'a [Account],
) -> Result<Vec<(&'a UserMapping, String, &'a Account)>> {
    ensure!(
        !mapping.is_empty(),
        "map at least one stock user to an existing Rust account"
    );
    let mut stock_users = BTreeSet::new();
    let mut rust_users = BTreeSet::new();
    mapping
        .iter()
        .map(|user| {
            let stock_id = stock.user_id(&user.stock)?;
            let account = rust
                .iter()
                .find(|account| account.name == user.rust)
                .with_context(|| format!("Rust account {:?} does not exist", user.rust))?;
            ensure!(
                stock_users.insert(stock_id.clone()) && rust_users.insert(&account.id),
                "each stock and Rust account can appear only once in the mapping"
            );
            Ok((user, stock_id, account))
        })
        .collect()
}

fn agreed_watch(rows: &[StockWatch]) -> std::result::Result<Option<(Watch, usize)>, Reason> {
    if !rows.iter().any(StockWatch::meaningful) {
        return Ok(None);
    }
    let mut active = rows.iter().filter(|row| !row.retained);
    let first = active.next().ok_or(Reason::RetainedStockRow)?;
    let watch = first.watch().map_err(|_| Reason::InvalidStockWatchState)?;
    let mut identical = 0;
    for row in active {
        if watch != row.watch().map_err(|_| Reason::InvalidStockWatchState)? {
            return Err(Reason::ConflictingStockRows);
        }
        identical += 1;
    }
    if !first.meaningful() {
        return Err(Reason::RetainedStockRow);
    }
    Ok(Some((watch, identical)))
}

fn plan_user<'a>(
    plan: &mut UserPlan<'_>,
    changes: &mut Vec<Change<'a>>,
    stock: &Stock,
    stock_user: &str,
    target: &Store,
    account: &'a Account,
    roots: &[Root<'_>],
    catalogue: &Catalog,
    rust_media: &RustMedia<'a>,
) -> Result<()> {
    let mut matches = BTreeMap::<&str, Vec<(String, &Path, Watch)>>::new();
    for (id, rows) in stock.user_data(stock_user)? {
        let path = stock
            .videos
            .get(&id)
            .and_then(|video| video.path.as_deref());
        let (watch, aliases) = match agreed_watch(&rows) {
            Ok(Some(agreed)) => agreed,
            Ok(None) => continue,
            Err(reason) => {
                plan.skip(&id, path, None, reason);
                continue;
            }
        };
        plan.identical_alias_rows += aliases;
        let Some(video) = stock.videos.get(&id) else {
            let other = stock.other_item(&id)?;
            let reason = if other.is_some() {
                Reason::UnsupportedStockItem
            } else {
                Reason::MissingStockItem
            };
            plan.skip(
                &id,
                other.as_ref().and_then(|(_, path)| path.as_deref()),
                None,
                reason,
            );
            continue;
        };
        let matched = if video.virtual_or_extra {
            Err(Reason::UnsupportedStockItem)
        } else if video.versioned {
            Err(Reason::StockVersionGroup)
        } else if path
            .and_then(|path| stock.path_counts.get(path))
            .is_some_and(|&count| count > 1)
        {
            Err(Reason::DuplicateStockPath)
        } else {
            rust_media.matching(video, roots, account, catalogue, &watch)
        };
        match matched {
            Ok(item) => matches.entry(item.watch_id()).or_default().push((
                id,
                path.expect("matched stock path"),
                watch,
            )),
            Err(reason) => plan.skip(&id, path, None, reason),
        }
    }
    let existing = target.watch(&account.id)?;
    for (item, rows) in matches {
        let unique = rows.len() == 1;
        for (id, path, watch) in rows {
            if !unique {
                plan.skip(
                    &id,
                    Some(path),
                    Some(item),
                    Reason::MultipleStockItemsForRustItem,
                );
            } else if let Some(existing) = existing.get(item) {
                if *existing == watch {
                    plan.already_matches += 1;
                } else {
                    plan.skip(&id, Some(path), Some(item), Reason::ExistingRustState);
                }
            } else {
                plan.to_insert += 1;
                changes.push(Change {
                    user: &account.id,
                    item,
                    watch,
                });
            }
        }
    }
    Ok(())
}
