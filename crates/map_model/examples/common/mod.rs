//! Shared output for the map cleanup examples.

use map_model::io::{
    map_reader::{read_map, MapFile},
    map_writer::write_map_with_prefix,
};

/// Keep introductory comments such as material declarations. The map writer
/// supplies its own header and IDs, even if the input omitted its format.
pub(super) fn write_and_check(source: &str, map: &MapFile) -> (String, MapFile) {
    let mut prefix = String::new();
    for line in source.lines() {
        let trimmed = line.trim_start();
        if let Some(comment) = trimmed.strip_prefix("//") {
            let body = comment.trim();
            let mut words = body.split_whitespace();
            let generated = match (words.next(), words.next()) {
                (Some("heron_brush"), Some("id")) => words
                    .next()
                    .is_some_and(|id| u64::from_str_radix(id, 16).is_ok()),
                (Some("entity"), Some(index)) => {
                    index.parse::<usize>().is_ok() && words.next().is_none()
                }
                _ => false,
            };
            if generated
                || body.starts_with("Game:")
                || body.starts_with("Format:")
                || body.starts_with("heron_brush format ")
            {
                continue;
            }
        } else if !trimmed.is_empty() {
            break;
        }
        prefix.push_str(line);
        prefix.push('\n');
    }
    let text = write_map_with_prefix(map, prefix);
    let check = read_map(&text, None).expect("the edited map reads back");
    assert_eq!(
        map.entities.len(),
        check.entities.len(),
        "entity count changed on write"
    );
    (text, check)
}
