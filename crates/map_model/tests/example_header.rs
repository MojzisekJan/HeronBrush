//! The cleanup examples must keep introductory comments without copying the map.

#[path = "../examples/common/mod.rs"]
mod common;

use map_model::io::map_reader::read_map;

#[test]
fn a_missing_format_does_not_duplicate_the_map() {
    let source = "// material brick\n\n{\n\"classname\" \"worldspawn\"\n}\n";
    let mut map = read_map(source, None).unwrap();
    map.entities[0]
        .properties
        .push(("message".into(), "edited".into()));
    let (text, result) = common::write_and_check(source, &map);
    assert!(text.starts_with("// material brick\n\n"));
    assert_eq!(result.entities.len(), 1);
    assert_eq!(result.entities[0].property("message"), Some("edited"));
}

#[test]
fn repeated_cleanup_keeps_one_header_and_the_first_entity_id() {
    let source = "   //Game: Quake\r\n\
                  // material brick\r\n\
                  // Format: Standard\r\n\
                  // heron_brush format 1\r\n\
                  // heron_brush id 7b\r\n\
                  // entity 0\r\n\
                  {\r\n\"classname\" \"worldspawn\"\r\n}\r\n";
    let map = read_map(source, None).unwrap();
    let (first, back) = common::write_and_check(source, &map);
    let (second, result) = common::write_and_check(&first, &back);
    assert_eq!(first, second);
    for marker in [
        "material brick",
        "Game:",
        "Format:",
        "heron_brush format",
        "heron_brush id",
        "entity 0",
    ] {
        assert_eq!(second.matches(marker).count(), 1, "{second}");
    }
    assert_eq!(result.game.as_deref(), Some("Quake"));
    assert_eq!(result.entities[0].id, Some(0x7b));
}
