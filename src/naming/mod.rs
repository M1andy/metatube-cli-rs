//! 编译期嵌入的规则只加载一次，输入和输出通过属性传递信息。
mod input;
mod output;
mod schema;

use std::sync::LazyLock;

use regex::Regex;

use self::schema::{Profile, Rule, Rules};

pub use input::{parse, Source};
pub use output::destination;

struct Engine {
    input: Vec<(Regex, Rule)>,
    profile: Profile,
}

static ENGINE: LazyLock<Engine> = LazyLock::new(|| {
    let rules: Rules =
        serde_json::from_slice(include_bytes!(concat!(env!("OUT_DIR"), "/rules.json")))
            .expect("无法加载内置命名规则");
    let input = rules
        .input
        .into_iter()
        .map(|rule| {
            let matcher = Regex::new(&rule.pattern).expect("构建时已校验正则");
            (matcher, rule)
        })
        .collect();
    Engine {
        input,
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
    fn test_naming_fc2_parts_and_no_studio_inference() {
        for (input, query, number, output) in [
            (
                "FC2PPV-1234567-1.mp4",
                "FC2-1234567",
                "FC2-PPV-1234567",
                "Original - Part 1.mp4",
            ),
            (
                "FC2-PPV-1234567-2-LTX.mp4",
                "FC2-1234567",
                "FC2-PPV-1234567",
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
