//! Keys typed with a Cyrillic keyboard layout on. A terminal sends the
//! character, not the key, so `n` arrives as `т` when the layout is Russian:
//! such a letter is read as the one on the same key of a US keyboard.

use ratatui::crossterm::event::{Event, KeyCode};

/// The event with a Cyrillic letter replaced by the Latin letter or bracket
/// of its key; any other event as it is. Upper case stays upper case.
///
/// A comma becomes `?`: that is what the `?` key types in the Russian PC
/// layout, and no key binding uses a comma.
pub fn to_latin(ev: Event) -> Event {
    match ev {
        Event::Key(mut k) => {
            if let KeyCode::Char(c) = k.code {
                k.code = KeyCode::Char(latin(c));
            }
            Event::Key(k)
        }
        ev => ev,
    }
}

fn latin(c: char) -> char {
    let Some(lower) = c.to_lowercase().next() else {
        return c;
    };
    let key = match lower {
        'й' => 'q',
        'ц' => 'w',
        'у' => 'e',
        'к' => 'r',
        'е' => 't',
        'н' => 'y',
        'г' => 'u',
        'ш' => 'i',
        'щ' | 'ў' => 'o', // Belarusian
        'з' => 'p',
        'х' => '[',
        'ъ' | 'ї' => ']', // Ukrainian
        'ф' => 'a',
        'ы' | 'і' => 's', // Ukrainian, Belarusian
        'в' => 'd',
        'а' => 'f',
        'п' => 'g',
        'р' => 'h',
        'о' => 'j',
        'л' => 'k',
        'д' => 'l',
        'я' => 'z',
        'ч' => 'x',
        'с' => 'c',
        'м' => 'v',
        'и' => 'b',
        'т' => 'n',
        'ь' => 'm',
        ',' => '?',
        _ => return c,
    };
    if c == lower {
        key
    } else {
        key.to_ascii_uppercase()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::crossterm::event::{KeyEvent, KeyModifiers};

    #[test]
    fn letters_by_key() {
        let typed = |s: &str| s.chars().map(latin).collect::<String>();
        assert_eq!(typed("йцукенгшщзхъ"), "qwertyuiop[]");
        assert_eq!(typed("фывапролд"), "asdfghjkl");
        assert_eq!(typed("ячсмить"), "zxcvbnm");
        assert_eq!(typed("ТАПЦ"), "NFGW");
        assert_eq!(typed("іїў"), "s]o");
        assert_eq!(typed(","), "?");
        // Everything else is itself.
        assert_eq!(typed("nNqG[]?0 éж"), "nNqG[]?0 éж");
    }

    #[test]
    fn modifiers_stay() {
        let key = |c, m| Event::Key(KeyEvent::new(KeyCode::Char(c), m));
        for m in [KeyModifiers::CONTROL, KeyModifiers::SHIFT] {
            assert_eq!(to_latin(key('с', m)), key('c', m));
        }
        let f7 = Event::Key(KeyEvent::new(KeyCode::F(7), KeyModifiers::NONE));
        assert_eq!(to_latin(f7.clone()), f7);
    }
}
