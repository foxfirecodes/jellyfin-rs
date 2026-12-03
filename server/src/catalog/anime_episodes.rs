use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, sync::LazyLock};

/// A TheTVDB coordinate. AniList mappings always use aired order.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub(super) struct TvdbEpisodePosition {
    pub series: u32,
    pub season: u16,
    pub number: u16,
}

#[derive(Clone, Copy)]
struct EpisodeRange {
    first: u16,
    last: u16,
    target: TvdbEpisodePosition,
}

pub(super) struct AnimeEpisodes(BTreeMap<u32, Vec<EpisodeRange>>);

pub(super) static BUNDLED: LazyLock<AnimeEpisodes> =
    LazyLock::new(|| AnimeEpisodes::parse(include_str!("../../data/anilist-tvdb.tsv")));

impl AnimeEpisodes {
    pub(super) fn parse(rows: &str) -> Self {
        let mut index: BTreeMap<u32, Vec<EpisodeRange>> = BTreeMap::new();
        for line in rows.lines().filter(|line| !line.starts_with('#')) {
            let [id, first, last, series, season, number] =
                line.split('\t').collect::<Vec<_>>()[..]
            else {
                panic!("invalid bundled AniList mapping row");
            };
            index
                .entry(id.parse().expect("AniList ID"))
                .or_default()
                .push(EpisodeRange {
                    first: first.parse().expect("first AniList episode"),
                    last: last.parse().expect("last AniList episode"),
                    target: TvdbEpisodePosition {
                        series: series.parse().expect("TheTVDB series ID"),
                        season: season.parse().expect("TheTVDB aired season"),
                        number: number.parse().expect("first TheTVDB aired episode"),
                    },
                });
        }
        Self(index)
    }

    pub(super) fn find(
        &self,
        anilist: u32,
        season: u16,
        number: u16,
        absolute_filename: bool,
    ) -> Option<TvdbEpisodePosition> {
        let ranges = self.0.get(&anilist)?;
        let mut matches = ranges.iter().filter_map(|range| {
            let mut target = range.target;
            if season == 1 {
                // AniList numbering is relative to one entry, which can cover part of a TVDB season.
                if !(range.first..=range.last).contains(&number) {
                    return None;
                }
                target.number += number - range.first;
            } else {
                // Prefer exact mappings, including across seasons and for specials.
                if absolute_filename
                    || season != target.season
                    || number < target.number
                    || number - target.number > range.last - range.first
                {
                    return None;
                }
                target.number = number;
            }
            Some(target)
        });
        if let Some(candidate) = matches.next() {
            return matches
                .all(|episode| episode == candidate)
                .then_some(candidate);
        }
        if absolute_filename
            || season == 1
                && ranges
                    .iter()
                    .any(|range| range.target.season != 1 || range.target.number != range.first)
        {
            return None;
        }
        // A base-series match can anchor explicitly numbered files beyond the
        // mapped episodes. A cour with an offset or split series cannot.
        let anchor = ranges.iter().find(|range| {
            range.first == 1 && range.target.season == 1 && range.target.number == 1
        })?;
        let series = anchor.target.series;
        if ranges.iter().any(|range| range.target.series != series) {
            return None;
        }
        Some(TvdbEpisodePosition {
            series,
            season,
            number,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_only_unambiguous_episode_coordinates() {
        let rows = AnimeEpisodes::parse(
            "5\t1\t12\t40\t2\t13\n6\t1\t2\t41\t0\t7\n7\t1\t2\t41\t1\t5\n7\t1\t2\t42\t1\t5",
        );
        let cour = TvdbEpisodePosition {
            series: 40,
            season: 2,
            number: 24,
        };
        assert_eq!(rows.find(5, 1, 12, true), Some(cour));
        assert_eq!(rows.find(5, 2, 24, false), Some(cour));
        assert_eq!(rows.find(5, 2, 24, true), None);
        assert_eq!(rows.find(5, 1, 13, false), None);
        assert_eq!(rows.find(5, 3, 24, false), None);
        assert_eq!(rows.find(7, 1, 2, false), None);
        assert_eq!(
            rows.find(6, 0, 8, false),
            Some(TvdbEpisodePosition {
                series: 41,
                season: 0,
                number: 8
            })
        );
    }

    #[test]
    fn bundled_cowboy_bebop_mapping_reconciles_dvd_and_aired_order() {
        for (local, aired) in [(1, 13), (2, 1), (18, 12), (19, 19), (26, 26)] {
            assert_eq!(
                BUNDLED.find(1, 1, local, true),
                Some(TvdbEpisodePosition {
                    series: 76885,
                    season: 1,
                    number: aired,
                })
            );
        }
    }

    #[test]
    fn explicit_later_seasons_and_specials_use_a_unique_base_series() {
        let rows = AnimeEpisodes::parse(
            "1\t1\t12\t40\t1\t1\n2\t1\t12\t40\t2\t13\n3\t1\t12\t40\t1\t1\n3\t13\t24\t41\t1\t1",
        );
        for season in [0, 2, 5] {
            assert_eq!(
                rows.find(1, season, 7, false),
                Some(TvdbEpisodePosition {
                    series: 40,
                    season,
                    number: 7,
                })
            );
        }
        assert_eq!(
            rows.find(1, 1, 13, false),
            Some(TvdbEpisodePosition {
                series: 40,
                season: 1,
                number: 13,
            })
        );
        assert_eq!(rows.find(1, 1, 13, true), None);
        assert_eq!(rows.find(1, 2, 7, true), None);
        assert_eq!(rows.find(2, 3, 7, false), None);
        assert_eq!(rows.find(3, 2, 7, false), None);
    }
}
