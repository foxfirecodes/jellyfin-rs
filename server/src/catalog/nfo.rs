use super::{Nfo, dedicated_movie_directory};
use crate::files::Source;
use anyhow::{Context, Result, bail, ensure};
use quick_xml::{Reader, events::Event};
use std::{
    fs::File,
    io::{ErrorKind, Read},
    path::Path,
};

const MAX_NFO_BYTES: u64 = 1024 * 1024;

pub(super) struct MovieNfo {
    source: Source,
    pub metadata: Nfo,
}

impl MovieNfo {
    pub fn read(root: &Path, movie: &Path, id: &str) -> Option<Self> {
        match Self::load(root, movie) {
            Ok(metadata) => metadata,
            Err(error) => {
                crate::report::warn(
                    format_args!("Movie NFO for item={id} was rejected"),
                    format_args!("{error:#}"),
                );
                None
            }
        }
    }

    fn load(root: &Path, movie: &Path) -> Result<Option<Self>> {
        let Some(source) = movie_sidecar(root, movie)? else {
            return Ok(None);
        };
        let read = || -> Result<Nfo> {
            let mut bytes = Vec::new();
            File::open(&source.path)?
                .take(MAX_NFO_BYTES + 1)
                .read_to_end(&mut bytes)?;
            ensure!(bytes.len() as u64 <= MAX_NFO_BYTES, "sidecar exceeds 1 MiB");
            decode_movie(&bytes)
        };
        let metadata = read().with_context(|| format!("read {}", source.path.display()))?;
        ensure!(
            Source::open(&source.path)? == source,
            "{} changed while reading its metadata",
            source.path.display()
        );
        Ok(Some(Self { source, metadata }))
    }

    pub fn verify(&self, root: &Path, movie: &Path) -> Result<()> {
        ensure!(
            movie_sidecar(root, movie)?.as_ref() == Some(&self.source),
            "{} changed before publishing its metadata",
            self.source.path.display()
        );
        Ok(())
    }
}

fn movie_sidecar(root: &Path, movie: &Path) -> Result<Option<Source>> {
    let parent = movie.parent().context("movie directory")?;
    let folder = parent.join("movie.nfo");
    let has_folder_sidecar = || match folder.symlink_metadata() {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error).with_context(|| format!("inspect {}", folder.display())),
    };
    if parent != root && has_folder_sidecar()? && dedicated_movie_directory(root, movie)? {
        return sidecar(&folder);
    }
    sidecar(&movie.with_extension("nfo"))
}

fn sidecar(path: &Path) -> Result<Option<Source>> {
    let metadata = match path.symlink_metadata() {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error).with_context(|| format!("inspect {}", path.display())),
    };
    ensure!(
        metadata.is_file(),
        "{} is not a regular file",
        path.display()
    );
    let source = Source::open(path)?;
    ensure!(
        source.size() <= MAX_NFO_BYTES,
        "{} exceeds 1 MiB",
        path.display()
    );
    Ok(Some(source))
}

fn decode_movie(bytes: &[u8]) -> Result<Nfo> {
    // Decode only after the entire XML document has a complete movie element.
    // The field deserializer alone can stop at the end of the first element.
    let mut reader = Reader::from_reader(bytes);
    let mut complete = false;
    loop {
        match reader.read_event()? {
            Event::Start(element) if !complete && element.name().as_ref() == b"movie" => {
                reader.read_to_end(element.name())?;
                complete = true;
            }
            Event::Empty(element) if !complete && element.name().as_ref() == b"movie" => {
                complete = true;
            }
            Event::Text(text) if text.as_ref().iter().all(u8::is_ascii_whitespace) => {}
            Event::Decl(_) if !complete => {}
            Event::Comment(_) | Event::PI(_) => {}
            Event::Eof if complete => break,
            _ => bail!("expected one complete <movie> document"),
        }
    }
    let mut metadata: Nfo = quick_xml::de::from_reader(bytes)?;
    metadata.title = nonempty(metadata.title);
    metadata.plot = nonempty(metadata.plot);
    Ok(metadata)
}

fn nonempty(value: Option<String>) -> Option<String> {
    value.and_then(|text| {
        let text = text.trim();
        (!text.is_empty()).then(|| text.to_owned())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_movie_sidecar_must_finish_before_using_any_fields() {
        for incomplete in [
            b"<movie><title>Unsafe prefix</title>" as &[u8],
            b"<movie><title>Unsafe prefix</title><plot>unfinished",
            b"<movie><title>Unsafe prefix</title></movie><extra>",
            b"<episode><title>Wrong root</title></episode>",
        ] {
            assert!(decode_movie(incomplete).is_err());
        }
    }

    #[test]
    fn blank_movie_fields_are_omitted_and_xml_entities_are_decoded() {
        let metadata = decode_movie(
            b"<?xml version=\"1.0\"?><movie><title>  </title><plot> A &amp; B </plot></movie>\n",
        )
        .unwrap();
        assert_eq!(metadata.title, None);
        assert_eq!(metadata.plot.as_deref(), Some("A & B"));
        assert_eq!(decode_movie(b"<movie><plot/></movie>").unwrap().plot, None);
    }
}
