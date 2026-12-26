//! 编译期嵌入的规则只加载一次，输入和输出通过属性传递信息。
mod input;
mod output;
mod parts;
mod schema;

use std::sync::LazyLock;

use regex::Regex;

use self::schema::{Profile, Rule, Rules, Series};

pub use input::{parse, Source};
pub use output::destination;
pub use parts::Parts;

struct Engine {
    input: Vec<(Regex, Rule)>,
    series: Vec<LocalSeries>,
    profile: Profile,
}

struct LocalSeries {
    matcher: Regex,
    config: Series,
    input: Vec<(Regex, Rule)>,
}

fn matchers(rules: Vec<Rule>) -> Vec<(Regex, Rule)> {
    rules
        .into_iter()
        .map(|rule| {
            let matcher = Regex::new(&rule.pattern).expect("构建时已校验正则");
            (matcher, rule)
        })
        .collect()
}

static ENGINE: LazyLock<Engine> = LazyLock::new(|| {
    let rules: Rules =
        serde_json::from_slice(include_bytes!(concat!(env!("OUT_DIR"), "/rules.json")))
            .expect("无法加载内置命名规则");
    let series = rules
        .series
        .into_iter()
        .map(|mut config| LocalSeries {
            matcher: Regex::new(&config.pattern).expect("构建时已校验系列正则"),
            input: matchers(std::mem::take(&mut config.rules)),
            config,
        })
        .collect();
    Engine {
        input: matchers(rules.input),
        series,
        profile: rules.profile,
    }
});

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{destination, parse};

    #[test]
    fn test_naming_versions_and_round_trip() {
        for (input, label, output) in [
            ("ABC-123.mp4", "无标记", "Original.mp4"),
            ("ABC-123-c.mp4", "有字幕", "Original-C.mp4"),
            ("ABC-123_uc.mkv", "已解码+有字幕", "Restored-C.mkv"),
            ("ABC-123.LtX.MP4", "已解码", "Restored.MP4"),
            ("ABC-123-C-LTX.mp4", "已解码+有字幕", "Restored-C.mp4"),
            ("ABC-123-C_restored.mp4", "已解码+有字幕", "Restored-C.mp4"),
            ("ABC-123_restored.mp4", "已解码", "Restored.mp4"),
            ("ABC-123-C-UC.mp4", "已解码+有字幕", "Restored-C.mp4"),
            (
                "ABC-123-C_restored-extra_2.mp4",
                "已解码+有字幕",
                "Restored-C.mp4",
            ),
            (
                "ABC-123 - Original-UC - Part 1.mp4",
                "已解码+有字幕",
                "Restored-C - Part 1.mp4",
            ),
            ("ABC-123-C-CD2.mp4", "有字幕", "Original-C - Part 2.mp4"),
            ("ABC-123 (1).mp4", "无标记", "Original Copy B.mp4"),
            (
                "ABC-123-LTX-C Copy b-CD2.mp4",
                "已解码+有字幕",
                "Restored-C Copy B - Part 2.mp4",
            ),
            (
                "ABC-123 - Restored-C Copy B - Part 2_1.mp4",
                "已解码+有字幕",
                "Restored-C Copy B - Part 2.mp4",
            ),
        ] {
            let filename = format!("ABC-123 - {output}");
            for name in [input, &filename] {
                let file = Path::new(name);
                let source = parse(file).unwrap();
                assert_eq!(source.label(), label, "{name}");
                assert_eq!(source.search_number, "ABC-123", "{name}");
                let dest = destination(Path::new("lib"), "演员", "ABC-123", file, &source).unwrap();
                assert_eq!(
                    dest,
                    Path::new("lib/演员/ABC-123").join(&filename),
                    "{name}"
                );
            }
        }
    }

    #[test]
    fn test_naming_local_series_prefixes_and_number_boundaries() {
        for prefix in [
            "FC2-", "FC-2-", "FC2PPV-", "fc2-ppv-", "FC2_PPV_", "FC2PPV_",
        ] {
            for digits in ["1", "02", "0001234567"] {
                let file = format!("{prefix}{digits}.mp4");
                let source = parse(Path::new(&file)).unwrap();
                assert!(source.local(), "{file}");
                assert_eq!(source.search_number, format!("FC2-{digits}"));
                assert_eq!(source.part(), None);
                assert_eq!(source.label(), "无标记");
            }
        }
        for file in [
            "FC2-1234567-1080.mp4",
            "FC2-1234567-2160.mp4",
            "FC2-1234567-0.mp4",
            "FC2-1234567-100.mp4",
            "FC2-1234567-B.mp4",
        ] {
            assert_eq!(parse(Path::new(file)).unwrap().part(), None, "{file}");
        }
        for file in [
            "FC2-1234AB-1.mp4",
            "FC2-PPV-C.mp4",
            "XFC2-1234-1.mp4",
            "ABC-123-1.mp4",
        ] {
            assert!(!parse(Path::new(file)).unwrap().local(), "{file}");
        }
    }

    #[test]
    fn test_naming_fc2_tag_order_and_round_trip() {
        for suffix in [
            "-02-C-LTX",
            "-2-UC",
            "-C-LTX-2",
            "-C-02-LTX",
            "-2-C_restored",
            "-C_restored-2",
            "-UC_2",
            "-UC-CD02",
            "-UC-Part-2",
            "-UC - Part 2",
            "-UC-Disc2",
            "-UC-DISK_2",
            "-UC.PT2",
        ] {
            let file = format!("FC2-PPV-0012345{suffix}.mkv");
            let output = "FC2-0012345 - Restored-C - Part 2.mkv";
            for name in [file.as_str(), output] {
                let source = parse(Path::new(name)).unwrap();
                assert_eq!(source.search_number, "FC2-0012345");
                assert_eq!(source.part(), Some(2), "{name}");
                assert_eq!(
                    source.display_label(),
                    "FC2 Part 2 · 已解码+有字幕",
                    "{name}"
                );
                let dest = destination(
                    Path::new("out"),
                    "演员",
                    "ignored",
                    Path::new(name),
                    &source,
                )
                .unwrap();
                assert_eq!(dest, Path::new("out/FC2/FC2-0012345").join(output));
            }
        }
    }

    #[test]
    fn test_naming_fc2_parts_and_no_studio_inference() {
        for (input, query, number, output) in [
            (
                "FC2PPV-1234567-1.mp4",
                "FC2-1234567",
                "FC2-1234567",
                "Original - Part 1.mp4",
            ),
            (
                "FC2-PPV-1234567-2-LTX.mp4",
                "FC2-1234567",
                "FC2-1234567",
                "Restored - Part 2.mp4",
            ),
            ("heyzo-1789.wmv", "heyzo-1789", "HEYZO-1789", "Original.wmv"),
            ("ABC-123-1.mp4", "ABC-123", "ABC-123", "Original.mp4"),
        ] {
            let file = Path::new(input);
            let source = parse(file).unwrap();
            assert_eq!(source.search_number, query);
            let dest = destination(Path::new("lib"), "演员", number, file, &source).unwrap();
            assert_eq!(
                dest.file_name().unwrap().to_str().unwrap(),
                format!("{number} - {output}")
            );
        }
    }

    #[test]
    fn test_naming_conflicts_and_duplicate_attributes() {
        for file in [
            "ABC-123-CD1-Part2.mp4",
            "ABC-123 Copy A (1).mp4",
            "FC2PPV-123456-1-CD2.mp4",
        ] {
            assert!(parse(Path::new(file)).is_err(), "{file}");
        }
        let parsed = parse(Path::new("ABC-123-C-C-CD2-CD2.mp4")).unwrap();
        assert_eq!(parsed.label(), "有字幕");
        assert_eq!(parsed.search_number, "ABC-123");
    }

    #[test]
    fn test_naming_rejects_invalid_archive_components() {
        let file = Path::new("ABC-123.mp4");
        let source = parse(file).unwrap();
        for bad in ["", ".", "..", "a/b", "a\\b", "C:"] {
            assert!(destination(Path::new("lib"), bad, "ABC-123", file, &source).is_err());
            assert!(destination(Path::new("lib"), "演员", bad, file, &source).is_err());
        }
    }
}
