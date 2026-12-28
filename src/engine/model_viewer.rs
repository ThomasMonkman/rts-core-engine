//! The model viewer's way in from the main menu: an entry in the Extras
//! menu that calls `LaunchModelViewer()` (`ui/user_api.rs`). The menu's
//! tables are locals of the game's `CreateUI`, out of a hook's reach, so the
//! entry is written into the script's text as it is read
//! (`Vfs::register_patch`). FAF's, LOUD's and the base game's main menu
//! build the same `menuExtras` table.

/// The script that builds the main menu.
pub const MENU: &str = "/lua/ui/menus/main.lua";

const TABLE: &str = "local menuExtras = {";

const ENTRY: &str = "        {\n            name = 'Model Viewer',\n            action = function() LaunchModelViewer() end,\n        },\n";

/// `main.lua` with a Model Viewer entry at the top of its Extras menu.
pub fn add_menu_entry(source: &[u8]) -> Vec<u8> {
    add_extras_entry(source, ENTRY)
}

/// `main.lua` with `entry` at the top of its Extras menu, in place of one
/// of the menu's blank rows (the menu has a fixed number). Unchanged when
/// the script isn't laid out as expected.
pub fn add_extras_entry(source: &[u8], entry: &str) -> Vec<u8> {
    // The base game's script isn't UTF-8 (a Latin-1 copyright sign in its
    // header): each byte as a character, and back, keeps it as it was.
    let text: String = source.iter().map(|&b| b as char).collect();
    let text = text.as_str();
    let patched = (|| {
        let table = text.find(TABLE)?;
        // The entries follow the table's `title = ...,` line.
        let title = table + text[table..].find("title")?;
        let first = title + text[title..].find('\n')? + 1;
        let end = first + text[first..].find("local menuTop")?;
        let mut out = String::with_capacity(text.len() + ENTRY.len());
        out.push_str(&text[..first]);
        out.push_str(entry);
        // The last blank row (`{ name = '', ... },`) makes room for it.
        let entries = &text[first..end];
        match entries.rfind("name = '',") {
            Some(blank) => {
                let open = entries[..blank].rfind('{')?;
                let close = blank + entries[blank..].find('}')? + 1;
                let close = close + entries[close..].find('\n').map_or(0, |n| n + 1);
                let line = entries[..open].rfind('\n').map_or(0, |n| n + 1);
                out.push_str(&entries[..line]);
                out.push_str(&entries[close..]);
            }
            None => out.push_str(entries),
        }
        out.push_str(&text[end..]);
        Some(out)
    })();
    match patched {
        Some(out) => out.chars().map(|c| c as u8).collect(),
        None => {
            tracing::warn!(entry, "the main menu's Extras table wasn't found: an entry is missing from it");
            source.to_vec()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MENU_LUA: &str = "function CreateUI()\n    local menuExtras = {\n        title = 'Extras',\n        {\n            name = 'Credits',\n            action = function() ButtonCredits() end,\n        },\n        {\n            name = '',\n            color = menuFontColorAlt,\n        },\n        {\n            name = '',\n            color = menuFontColorAlt,\n        },\n    }\n    local menuTop = {\n        {\n            name = '',\n        },\n    }\nend\n";

    #[test]
    fn adds_the_entry_in_place_of_a_blank_row() {
        let out = String::from_utf8(add_menu_entry(MENU_LUA.as_bytes())).unwrap();
        let extras = &out[..out.find("local menuTop").unwrap()];
        assert!(extras.find("Model Viewer").unwrap() < extras.find("Credits").unwrap());
        assert_eq!(extras.matches("name = '',").count(), 1, "{extras}");
        assert_eq!(extras.matches("name = ").count(), 3);
        // The top menu's own blank row is left alone.
        assert_eq!(out.matches("name = '',").count(), 2);
        assert_eq!(add_menu_entry(b"return 1"), b"return 1");
        // Bytes that aren't UTF-8 come through as they were.
        let latin = [b"-- \xa9\n".as_slice(), MENU_LUA.as_bytes()].concat();
        let out = add_menu_entry(&latin);
        assert!(out.starts_with(b"-- \xa9\n") && out.len() > latin.len());
    }

    /// FAF's own main menu takes the entry and keeps its number of rows.
    #[test]
    fn patches_the_real_menus() {
        let Some(source) = crate::test_data::require_fa_file("model viewer menu patch", "lua/ui/menus/main.lua") else {
            return;
        };
        let text = String::from_utf8_lossy(&source);
        let out = String::from_utf8(add_menu_entry(&source)).unwrap();
        let rows = |s: &str| s[s.find(TABLE).unwrap()..s.find("local menuTop").unwrap()].matches("name = ").count();
        assert!(out.contains("LaunchModelViewer()"));
        assert_eq!(rows(&out), rows(&text));
    }
}
