/// A process's current directory: a drive and the components below its
/// root. There is one per process; Windows keeps one per drive, which
/// matters only for drive-relative paths such as `D:file`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WinCwd {
    pub drive: char,
    pub dir: Vec<String>,
}

impl WinCwd {
    /// The root of `drive`.
    pub fn root(drive: char) -> Self {
        Self {
            drive: drive.to_ascii_uppercase(),
            dir: Vec::new(),
        }
    }

    /// `C:\dir\sub`; the root is `C:\`.
    pub fn to_windows(&self) -> String {
        windows_string(self.drive, &self.dir)
    }
}

pub(crate) fn windows_string(drive: char, components: &[String]) -> String {
    let mut s = format!("{drive}:\\");
    s.push_str(&components.join("\\"));
    s
}

/// A device a name can refer to instead of a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Device {
    /// `NUL`: reads end at once, writes vanish.
    Null,
    /// `CON`: the console, input or output depending on how it is opened.
    Console,
    /// `CONIN$`
    ConsoleIn,
    /// `CONOUT$`
    ConsoleOut,
}

/// An absolute, normalized path on a drive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AbsPath {
    /// Uppercase ASCII letter.
    pub drive: char,
    /// The names below the drive root; no separators, no `.` or `..`.
    pub components: Vec<String>,
    /// The path was written with a trailing separator, so it can only name
    /// a directory.
    pub trailing_separator: bool,
    /// Written as `\\?\...`: taken literally, not normalized.
    pub extended: bool,
}

impl AbsPath {
    pub fn to_windows(&self) -> String {
        windows_string(self.drive, &self.components)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Parsed {
    Path(AbsPath),
    Device(Device),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PathError {
    /// The empty string names nothing.
    Empty,
    /// A component contains a character no name may contain, or is not a
    /// valid drive spelling.
    InvalidName,
    /// A component is longer than any filesystem name can be.
    NameTooLong,
    /// A well-formed path this implementation does not support (UNC
    /// shares, device paths other than the null device and the console).
    Unsupported(&'static str),
}

/// The longest name (one path component) accepted: 255 UTF-16 code units, as
/// on NTFS.
const MAX_COMPONENT_UTF16: usize = 255;

const ILLEGAL: &[char] = &['<', '>', ':', '"', '|', '?', '*'];

fn is_separator(c: char) -> bool {
    c == '\\' || c == '/'
}

fn device_of(component: &str) -> Result<Option<Device>, PathError> {
    // A device name is recognized before the first dot, ignoring case and
    // anything after the dot (`NUL.txt` is still the null device).
    let stem = component.split('.').next().unwrap_or("").trim_end();
    let upper = stem.to_ascii_uppercase();
    Ok(match upper.as_str() {
        "NUL" => Some(Device::Null),
        "CON" => Some(Device::Console),
        "CONIN$" => Some(Device::ConsoleIn),
        "CONOUT$" => Some(Device::ConsoleOut),
        "PRN" | "AUX" => return Err(PathError::Unsupported("legacy device")),
        s if (s.len() == 4)
            && (s.starts_with("COM") || s.starts_with("LPT"))
            && s.as_bytes()[3].is_ascii_digit()
            && s.as_bytes()[3] != b'0' =>
        {
            return Err(PathError::Unsupported("legacy device"));
        }
        _ => None,
    })
}

/// Splits `rest` into normalized components, applying `.`, `..`, empty
/// components and (when `normalize`) the trailing dot and space rule and
/// name validation. `base` is the directory to start from.
fn walk(base: &[String], rest: &str, normalize: bool) -> Result<(Vec<String>, bool), PathError> {
    let mut components: Vec<String> = base.to_vec();
    let separator = if normalize {
        is_separator
    } else {
        |c: char| c == '\\'
    };
    let trailing = rest.chars().last().is_some_and(separator);
    for raw in rest.split(separator) {
        if raw.is_empty() {
            continue;
        }
        if normalize {
            match raw {
                "." => continue,
                ".." => {
                    components.pop(); // above the root stays at the root
                    continue;
                }
                _ => {}
            }
        }
        let mut name = raw;
        if normalize {
            name = name.trim_end_matches(['.', ' ']);
            if name.is_empty() {
                continue; // "..." and the like vanish
            }
        }
        if name
            .chars()
            .any(|c| ILLEGAL.contains(&c) || (c as u32) < 0x20)
        {
            return Err(PathError::InvalidName);
        }
        if name.encode_utf16().count() > MAX_COMPONENT_UTF16 {
            return Err(PathError::NameTooLong);
        }
        components.push(name.to_string());
    }
    Ok((components, trailing))
}

fn drive_letter(s: &str) -> Option<char> {
    let mut chars = s.chars();
    let (letter, colon) = (chars.next()?, chars.next()?);
    (letter.is_ascii_alphabetic() && colon == ':').then(|| letter.to_ascii_uppercase())
}

/// Applies Windows' path rules to `input`, resolving relative forms against
/// `cwd`.
pub fn parse(input: &str, cwd: &WinCwd) -> Result<Parsed, PathError> {
    if input.is_empty() {
        return Err(PathError::Empty);
    }

    // `\\?\X:\...` (and the `\??\` spelling): taken literally.
    if let Some(rest) = input
        .strip_prefix(r"\\?\")
        .or_else(|| input.strip_prefix(r"\??\"))
    {
        if rest.len() >= 3 && rest.as_bytes()[1] == b':' && rest.as_bytes()[2] == b'\\' {
            let drive = drive_letter(rest).ok_or(PathError::InvalidName)?;
            let (components, trailing) = walk(&[], &rest[3..], false)?;
            return Ok(Parsed::Path(AbsPath {
                drive,
                components,
                trailing_separator: trailing,
                extended: true,
            }));
        }
        if rest.len() == 2 && drive_letter(rest).is_some() {
            return Err(PathError::Unsupported("volume path"));
        }
        return Err(PathError::Unsupported(
            "extended path that is not a drive path",
        ));
    }

    // `\\.\NAME`: the device namespace.
    if let Some(rest) = input.strip_prefix(r"\\.\") {
        return match device_of(rest) {
            Ok(Some(device)) if !rest.contains(['\\', '/']) => Ok(Parsed::Device(device)),
            Ok(_) => Err(PathError::Unsupported("device path")),
            Err(e) => Err(e),
        };
    }

    // `\\server\share`: UNC.
    if input.starts_with(r"\\") || input.starts_with("//") {
        return Err(PathError::Unsupported("UNC path"));
    }

    // A device name as the last component of an ordinary path.
    let last = input
        .rsplit(is_separator)
        .next()
        .filter(|c| !c.is_empty())
        // A drive-relative spelling such as `C:NUL` has the drive on it.
        .map(|c| drive_letter(c).map_or(c, |_| &c[2..]))
        .unwrap_or("");
    if !last.is_empty() {
        if let Some(device) = device_of(last)? {
            return Ok(Parsed::Device(device));
        }
    }

    let (drive, base, rest): (char, Vec<String>, &str) = if let Some(drive) = drive_letter(input) {
        let after = &input[2..];
        if after.starts_with(is_separator) {
            (drive, Vec::new(), after) // C:\dir
        } else if drive == cwd.drive {
            (drive, cwd.dir.clone(), after) // C:dir, on the current drive
        } else {
            // C:dir on another drive: relative to that drive's current
            // directory, which is its root here (INFERRED).
            (drive, Vec::new(), after)
        }
    } else if input.starts_with(is_separator) {
        (cwd.drive, Vec::new(), input) // \dir: rooted on the current drive
    } else {
        (cwd.drive, cwd.dir.clone(), input) // dir: relative
    };

    let (components, trailing) = walk(&base, rest, true)?;
    Ok(Parsed::Path(AbsPath {
        drive,
        components,
        trailing_separator: trailing,
        extended: false,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cwd() -> WinCwd {
        WinCwd {
            drive: 'C',
            dir: vec!["Users".into(), "me".into()],
        }
    }

    fn path(input: &str) -> String {
        match parse(input, &cwd()).unwrap_or_else(|e| panic!("{input:?}: {e:?}")) {
            Parsed::Path(p) => p.to_windows(),
            Parsed::Device(d) => panic!("{input:?} is a device: {d:?}"),
        }
    }

    fn err(input: &str) -> PathError {
        parse(input, &cwd()).unwrap_err()
    }

    #[test]
    fn absolute_relative_and_rooted_forms() {
        assert_eq!(path(r"C:\a\b"), r"C:\a\b");
        assert_eq!(path(r"c:\a\b"), r"C:\a\b", "the drive letter is uppercased");
        assert_eq!(path("C:/a/b"), r"C:\a\b", "either separator");
        assert_eq!(path(r"D:\x"), r"D:\x");
        assert_eq!(path(r"\top"), r"C:\top", "rooted: the current drive's root");
        assert_eq!(path("/top/x"), r"C:\top\x");
        assert_eq!(
            path("file.txt"),
            r"C:\Users\me\file.txt",
            "relative to the current directory"
        );
        assert_eq!(path(r"sub\file"), r"C:\Users\me\sub\file");
        assert_eq!(
            path("C:file"),
            r"C:\Users\me\file",
            "drive-relative on the current drive"
        );
        assert_eq!(
            path("D:file"),
            r"D:\file",
            "drive-relative on another drive: its root"
        );
        assert_eq!(path(r"C:\"), r"C:\");
        assert_eq!(path(r"\"), r"C:\");
    }

    #[test]
    fn dot_and_dotdot_and_empty_components_collapse() {
        assert_eq!(path(r"C:\a\.\b"), r"C:\a\b");
        assert_eq!(path(r"C:\a\b\..\c"), r"C:\a\c");
        assert_eq!(path(r"C:\a\\b///c"), r"C:\a\b\c");
        assert_eq!(
            path(r"C:\..\..\x"),
            r"C:\x",
            "above the root stays at the root"
        );
        assert_eq!(path(r"..\other"), r"C:\Users\other");
        assert_eq!(path(r".\here"), r"C:\Users\me\here");
        assert_eq!(path(".."), r"C:\Users");
        assert_eq!(path(r"C:\a\..\.."), r"C:\");
    }

    #[test]
    fn trailing_dots_and_spaces_are_stripped_from_names() {
        assert_eq!(path(r"C:\a.\b "), r"C:\a\b");
        assert_eq!(path(r"C:\x...\y. . "), r"C:\x\y");
        assert_eq!(
            path(r"C:\a\...\b"),
            r"C:\a\b",
            "a name of only dots vanishes"
        );
        assert_eq!(
            path(r"C:\.hidden"),
            r"C:\.hidden",
            "leading dots are part of the name"
        );
        assert_eq!(path(r"C:\a b\c d"), r"C:\a b\c d", "inner spaces are kept");
    }

    #[test]
    fn trailing_separator_is_remembered() {
        let Parsed::Path(p) = parse(r"C:\dir\", &cwd()).unwrap() else {
            panic!()
        };
        assert!(p.trailing_separator);
        let Parsed::Path(p) = parse(r"C:\dir", &cwd()).unwrap() else {
            panic!()
        };
        assert!(!p.trailing_separator);
    }

    #[test]
    fn illegal_characters_and_long_names_are_rejected() {
        for bad in [
            "a<b",
            "a>b",
            "a|b",
            "a?b",
            "a*b",
            "a\"b",
            "C:\\dir\\a:b",
            "x\u{1}y",
        ] {
            assert_eq!(err(bad), PathError::InvalidName, "{bad:?}");
        }
        assert_eq!(err(""), PathError::Empty);
        assert_eq!(err(&"x".repeat(256)), PathError::NameTooLong);
        assert_eq!(path(&format!(r"C:\{}", "x".repeat(255))).len(), 3 + 255);
        // The limit counts UTF-16 units: an astral character is two.
        assert_eq!(err(&"\u{1F600}".repeat(128)), PathError::NameTooLong);
        assert!(parse(&"\u{1F600}".repeat(127), &cwd()).is_ok());
    }

    #[test]
    fn extended_paths_are_taken_literally() {
        let Parsed::Path(p) = parse(r"\\?\C:\a\b.", &cwd()).unwrap() else {
            panic!()
        };
        assert!(p.extended);
        assert_eq!(p.components, ["a", "b."], "no trailing-dot stripping");
        // `.` and `..` are just (nonexistent) names, never traversal.
        let Parsed::Path(p) = parse(r"\\?\C:\a\..\b", &cwd()).unwrap() else {
            panic!()
        };
        assert_eq!(p.components, ["a", "..", "b"]);
        // Forward slashes are not separators in an extended path.
        let Parsed::Path(p) = parse(r"\\?\C:\a/b", &cwd()).unwrap() else {
            panic!()
        };
        assert_eq!(p.components, ["a/b"]);
        assert_eq!(err(r"\\?\C:\a\b?c"), PathError::InvalidName);
        assert!(matches!(
            err(r"\\?\UNC\srv\share"),
            PathError::Unsupported(_)
        ));
        assert!(matches!(err(r"\\?\C:"), PathError::Unsupported(_)));
    }

    #[test]
    fn devices_are_recognized_in_any_directory_and_with_any_extension() {
        for (input, device) in [
            ("NUL", Device::Null),
            ("nul", Device::Null),
            ("NUL.txt", Device::Null),
            (r"C:\some\dir\nul", Device::Null),
            ("con", Device::Console),
            ("CONIN$", Device::ConsoleIn),
            ("conout$", Device::ConsoleOut),
            (r"\\.\NUL", Device::Null),
            (r"\\.\CONOUT$", Device::ConsoleOut),
            ("C:NUL", Device::Null),
        ] {
            assert_eq!(
                parse(input, &cwd()),
                Ok(Parsed::Device(device)),
                "{input:?}"
            );
        }
        assert!(matches!(err("COM1"), PathError::Unsupported(_)));
        assert!(matches!(err("lpt9"), PathError::Unsupported(_)));
        assert!(matches!(err("PRN"), PathError::Unsupported(_)));
        assert!(matches!(err("AUX.x"), PathError::Unsupported(_)));
        // Not devices: longer names, and a name that merely contains one.
        assert_eq!(path("NULL"), r"C:\Users\me\NULL");
        assert_eq!(path("CONSOLE.txt"), r"C:\Users\me\CONSOLE.txt");
        assert_eq!(path("COM0"), r"C:\Users\me\COM0");
        assert!(matches!(err(r"\\.\C:"), PathError::Unsupported(_)));
        assert!(matches!(
            err(r"\\.\PhysicalDrive0"),
            PathError::Unsupported(_)
        ));
    }

    #[test]
    fn unc_paths_are_unsupported_not_misparsed() {
        assert!(matches!(
            err(r"\\server\share\f"),
            PathError::Unsupported(_)
        ));
        assert!(matches!(err("//server/share"), PathError::Unsupported(_)));
    }

    #[test]
    fn a_non_letter_before_the_colon_is_not_a_drive() {
        assert_eq!(
            err("1:\\x"),
            PathError::InvalidName,
            "a colon in a name is illegal"
        );
        assert_eq!(err("xy:"), PathError::InvalidName);
    }
}
