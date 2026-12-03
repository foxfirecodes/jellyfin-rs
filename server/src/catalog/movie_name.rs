//! Movie name cleanup follows Jellyfin 12.4's VideoResolver and NamingOptions
//! for release years, common video release tags, and bracketed release groups.

use super::dedicated_movie_directory;
use std::path::Path;

pub(super) struct MovieName {
    pub file_title: String,
    pub folder_title: Option<String>,
    pub year: Option<u16>,
}

impl MovieName {
    pub(super) fn read(root: &Path, path: &Path) -> Self {
        let stem = path.file_stem().unwrap_or_default().to_string_lossy();
        let (file_title, file_year) = parse(&stem);
        let (folder_title, folder_year) = if dedicated_movie_directory(root, path).unwrap_or(false)
            && let Some(folder) = path.parent().and_then(Path::file_name)
        {
            let folder = folder.to_string_lossy();
            let (title, year) = parse(&folder);
            (Some(title.to_owned()), year)
        } else {
            (None, None)
        };
        Self {
            file_title: file_title.to_owned(),
            folder_title,
            year: file_year.or(folder_year),
        }
    }
}

pub(super) fn parse(stem: &str) -> (&str, Option<u16>) {
    if let Some((title, year)) = release_year(stem) {
        return (clean_release(title), Some(year));
    }
    let cleaned = clean_release(stem);
    release_year(cleaned).map_or((cleaned, None), |(title, year)| {
        (clean_release(title), Some(year))
    })
}

fn separator(c: char) -> bool {
    c.is_whitespace() || matches!(c, '_' | ',' | '.' | '(' | ')' | '[' | ']' | '-')
}

fn trim_separator(title: &str) -> &str {
    // A closing bracket or parenthesis can belong to the title itself.
    title.trim_end_matches(|c: char| {
        c.is_whitespace() || matches!(c, '_' | ',' | '.' | '(' | '[' | '-')
    })
}

fn release_year(name: &str) -> Option<(&str, u16)> {
    let find = |punctuated: bool| {
        name.char_indices().rev().find_map(|(offset, digit)| {
            if !matches!(digit, '1' | '2') {
                return None;
            }
            let prefix = &name[..offset];
            let previous = prefix.chars().next_back()?;
            if !(separator(previous) && (!punctuated || !previous.is_whitespace())) {
                return None;
            }
            let suffix = name.get(offset + 4..)?;
            if !suffix.chars().next().is_none_or(separator) || calendar_date(suffix) {
                return None;
            }
            let year = name.get(offset..offset + 4)?.parse::<u16>().ok()?;
            let title = trim_separator(prefix);
            ((1900..=2099).contains(&year) && !title.is_empty()).then_some((title, year))
        })
    };
    // Jellyfin tries punctuation-delimited years before the space-delimited fallback.
    find(true).or_else(|| find(false))
}

fn calendar_date(suffix: &str) -> bool {
    let [separator1, month1, month2, separator2, day1, day2, ..] = suffix.as_bytes() else {
        return false;
    };
    [separator1, separator2]
        .into_iter()
        .all(|b| !b.is_ascii_alphanumeric() && *b != b'_')
        && [month1, month2, day1, day2]
            .into_iter()
            .all(u8::is_ascii_digit)
}

fn clean_release(stem: &str) -> &str {
    let mut title = stem.trim();
    if let Some(group) = title.strip_prefix('[')
        && let Some((_, rest)) = group.split_once(']')
        && !rest.trim().is_empty()
    {
        title = rest.trim_start();
    }
    // Common video tags from the pinned resolver. The boundary check keeps
    // unrelated words such as "HDRoom" and "DTSound".
    const TAGS: &[&str] = &[
        "3d", "sbs", "hdr", "hdc", "uhd", "ultrahd", "4k", "ac3", "dts", "aac", "dvdrip", "hdtv",
        "brrip", "bdrip", "480p", "480i", "576p", "576i", "720p", "720i", "1080p", "1080i",
        "2160p", "bluray", "blu-ray", "web-dl", "x264", "x265", "h264", "h265", "unrated", "remux",
        "repack",
    ];
    for (offset, boundary) in title.char_indices().filter(|(_, c)| separator(*c)) {
        let tail = &title[offset + boundary.len_utf8()..];
        if TAGS.iter().any(|tag| {
            tail.get(..tag.len())
                .is_some_and(|candidate| candidate.eq_ignore_ascii_case(tag))
                && tail[tag.len()..].chars().next().is_none_or(separator)
        }) && !trim_separator(&title[..offset]).is_empty()
        {
            title = trim_separator(&title[..offset]);
            break;
        }
    }
    while let Some(open) = title.strip_suffix(']').and_then(|body| body.rfind('[')) {
        let rest = trim_separator(&title[..open]);
        if rest.is_empty() {
            break;
        }
        title = rest;
    }
    title
}

#[cfg(test)]
mod tests {
    use super::parse;

    #[test]
    fn release_year_and_titles_follow_the_pinned_movie_cases() {
        // Representative inputs from Jellyfin v12.4 CleanDateTimeTests and CleanStringTests.
        for (name, title, year) in [
            ("300 (2006)", "300", Some(2006)),
            ("St. Vincent (2014)", "St. Vincent", Some(2014)),
            ("Super movie(2009)", "Super movie", Some(2009)),
            (
                "My Movie (1997) - GreatestReleaseGroup 2019",
                "My Movie",
                Some(1997),
            ),
            (
                "3.Days.to.Kill.2014.720p.BluRay.x264.YIFY",
                "3.Days.to.Kill",
                Some(2014),
            ),
            ("My Movie 2013-12-09", "My Movie 2013-12-09", None),
            (
                "Last.Call.for.Nowhere.WEB-DL.1080p",
                "Last.Call.for.Nowhere",
                None,
            ),
            ("[rec]", "[rec]", None),
            ("1917", "1917", None),
            (
                "Movie (The Return) (2014) [Group]",
                "Movie (The Return)",
                Some(2014),
            ),
            (
                "KPop Demon Hunters (2025) (1080p BluRay x265 10bit EAC3 Atmos 7.1 Celdra) [QxR]",
                "KPop Demon Hunters",
                Some(2025),
            ),
        ] {
            assert_eq!(parse(name), (title, year), "{name}");
        }
    }
}
