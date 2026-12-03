use super::series_metadata::{series_name, title_key};

pub(super) struct EpisodeNumbers {
    start: usize,
    pub season: u16,
    pub first: u16,
    pub last: Option<u16>,
}

pub(super) fn coordinates(stem: &str) -> Option<EpisodeNumbers> {
    let lower = stem.to_ascii_lowercase();
    let tokens = || {
        lower
            .char_indices()
            .filter(|&(index, character)| {
                character.is_ascii_alphanumeric()
                    && (index == 0 || !lower.as_bytes()[index - 1].is_ascii_alphanumeric())
            })
            .map(|(index, _)| {
                let token = lower[index..]
                    .split(|character: char| !character.is_ascii_alphanumeric())
                    .next()
                    .expect("alphanumeric token");
                (index, token)
            })
    };
    let mut parts = tokens().peekable();
    while let Some((start, part)) = parts.next() {
        if let Some(season) = part.strip_prefix('s') {
            let numbers = season
                .split_once('e')
                .or_else(|| Some((season, parts.peek()?.1.strip_prefix('e')?)));
            if let Some((season, episodes)) = numbers
                && let Ok(season) = season.parse()
                && let Some((first, last)) = explicit_range(episodes)
            {
                return Some(EpisodeNumbers {
                    start,
                    season,
                    first,
                    last,
                });
            }
        }
    }
    tokens().find_map(|(start, part)| {
        let (season, episode) = part.strip_prefix('s').unwrap_or(part).split_once('x')?;
        let (season, episode) = (season.parse::<u16>().ok()?, episode.parse::<u16>().ok()?);
        // Resolution tags occupy the same lexical shape as older 1x02 names.
        (season < 320 || episode < 144).then_some(EpisodeNumbers {
            start,
            season,
            first: episode,
            last: None,
        })
    })
}

pub(super) fn series_label(stem: &str) -> Option<(&str, Option<u16>)> {
    let stem = without_release_tags(stem);
    let marker = coordinates(stem)?;
    if marker.season == 0 {
        return None;
    }
    let label = stem[..marker.start].trim_end_matches([' ', '.', '_', '-']);
    let (name, year) = super::movie_name::parse(label);
    (!title_key(name).is_empty()).then_some((name, year))
}

fn explicit_range(episodes: &str) -> Option<(u16, Option<u16>)> {
    let mut numbers = episodes.split('e').map(str::parse::<u16>);
    let first = numbers.next()?.ok()?;
    let mut last = first;
    for number in numbers {
        let number = number.ok()?;
        if number <= last {
            return None;
        }
        last = number;
    }
    Some((first, (last != first).then_some(last)))
}

fn without_release_tags(raw: &str) -> &str {
    let trim = |ch| matches!(ch, ' ' | '_' | '\t');
    let mut name = raw.trim_matches(trim);
    if let Some((_, rest)) = name.strip_prefix('[').and_then(|name| name.split_once(']'))
        && rest.starts_with(trim)
    {
        name = rest.trim_start_matches(trim);
    }
    loop {
        let tag = name
            .strip_suffix(']')
            .and_then(|stem| stem.rsplit_once('['))
            .or_else(|| {
                name.strip_suffix(')')
                    .and_then(|stem| stem.rsplit_once('('))
            });
        let Some((before, _)) = tag else { return name };
        name = before.trim_end_matches(trim);
    }
}

fn number(token: &str) -> Option<u16> {
    let token = token.to_ascii_lowercase();
    let token = token
        .strip_prefix("ep")
        .or_else(|| token.strip_prefix('e'))
        .unwrap_or(&token);
    let digits = if let Some((digits, version)) = token.split_once('v') {
        if version.is_empty() || !version.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        digits
    } else {
        &token
    };
    (digits.len() <= 4 && digits.bytes().all(|byte| byte.is_ascii_digit()))
        .then(|| digits.parse::<u16>().ok())
        .flatten()
        .filter(|&value| value > 0)
}

fn hyphen_episodes(stem: &str) -> impl Iterator<Item = (&str, u16)> {
    stem.rmatch_indices(" - ").filter_map(move |(split, _)| {
        let episode = stem[split + 3..].split_ascii_whitespace().next()?;
        Some((&stem[..split], number(episode)?))
    })
}

pub(super) fn absolute_number(raw: &str, series: &str) -> Option<u16> {
    let stem = without_release_tags(raw).replace('_', " ");
    let title = title_key(&series_name(series).0);
    let exact = title_key(series);
    hyphen_episodes(&stem).find_map(|(label, episode)| {
        let key = title_key(label);
        (key == title || key == exact).then_some(episode)
    })
}

pub(super) fn number_in_season(raw: &str) -> Option<u16> {
    let stem = without_release_tags(raw);
    let name = stem.replace('_', " ");
    if let Some((_, episode)) = hyphen_episodes(&name).next() {
        return Some(episode);
    }
    if let Some((_, last)) = stem.rsplit_once('_')
        && let Some(number) = number(last)
        && number < 1900
    {
        return Some(number);
    }
    let first = name.split_ascii_whitespace().next()?;
    if first.to_ascii_lowercase().starts_with("ep") || first == name {
        return number(first);
    }
    // A season directory can supply the season for filenames such as "03 - The Storm".
    number(first).filter(|&episode| episode < 1900)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_coordinates_take_precedence_over_video_dimensions() {
        let parsed =
            |stem| coordinates(stem).map(|numbers| (numbers.season, numbers.first, numbers.last));
        assert_eq!(
            parsed("[1920x1080] Harbor S02.E03 - The Storm"),
            Some((2, 3, None))
        );
        assert_eq!(parsed("Harbor.S01E09E10.1080p"), Some((1, 9, Some(10))));
        assert_eq!(parsed("Harbor S02.E09E10E12"), Some((2, 9, Some(12))));
        assert_eq!(parsed("Harbor S01E09E01"), None);
        assert_eq!(parsed("Harbor 1x09"), Some((1, 9, None)));
        assert_eq!(parsed("Harbor 2024x09"), Some((2024, 9, None)));
        assert_eq!(parsed("[Crew] Harbor - 03 (1920x1080 HEVC FLAC)"), None);
    }

    #[test]
    fn trusted_season_folders_allow_numbered_releases_with_aliases_and_tags() {
        for (stem, episode) in [
            ("[Crew] Alias - 03 [1080p][AAC][checksum]", 3),
            ("[Crew] S2 - 04 - The Storm [1920x1080]", 4),
            ("[Crew]_Alias_EP05_[BD_1080p_AAC]_(Bundle)", 5),
            ("[Crew]_Alias!_06_(1920x1080_HEVC_FLAC)_[hash]", 6),
            ("07 - A New Day", 7),
        ] {
            assert_eq!(number_in_season(stem), Some(episode), "{stem}");
        }
        assert_eq!(number_in_season("Alias - 03-04"), None);
        assert_eq!(number_in_season("Alias_2024 [1080p]"), None);
        assert_eq!(
            absolute_number("[Crew] Other Show - 03 [AAC]", "Harbor"),
            None
        );
    }

    #[test]
    fn series_labels_end_before_the_episode_marker() {
        assert_eq!(
            series_label("[Crew] L'étoile.2017.S01E01.1080p"),
            Some(("L'étoile", Some(2017)))
        );
        assert_eq!(
            series_label("Unnamed S02.E07 - A title (2024)"),
            Some(("Unnamed", None))
        );
        assert_eq!(series_label("S01E01 - A title"), None);
        assert_eq!(series_label("Show S00E01"), None);
        assert_eq!(series_label("Show - 12 (1920x1080)"), None);
    }
}
