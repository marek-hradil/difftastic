//! Syntax highlighting using Helix editor themes.
//!
//! A Helix theme is a TOML file mapping highlight scopes (tree-sitter
//! capture names such as `keyword.control.import`) to styles, with an
//! optional `[palette]` of named colours and an optional `inherits`
//! key naming a parent theme.
//!
//! See <https://docs.helix-editor.com/themes.html>.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use owo_colors::{AnsiColors, DynColors, Style};

use crate::constants::Side;
use crate::hash::DftHashMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Color {
    Rgb(u8, u8, u8),
    Ansi(AnsiColors),
}

impl Color {
    fn parse(s: &str) -> Option<Self> {
        if let Some(hex) = s.strip_prefix('#') {
            if hex.len() != 6 {
                return None;
            }
            let channel = |i: usize| u8::from_str_radix(&hex[i..i + 2], 16).ok();
            return Some(Self::Rgb(channel(0)?, channel(2)?, channel(4)?));
        }

        let ansi = match s {
            "black" => AnsiColors::Black,
            "red" => AnsiColors::Red,
            "green" => AnsiColors::Green,
            "yellow" => AnsiColors::Yellow,
            "blue" => AnsiColors::Blue,
            "magenta" => AnsiColors::Magenta,
            "cyan" => AnsiColors::Cyan,
            "gray" => AnsiColors::BrightBlack,
            "light-red" => AnsiColors::BrightRed,
            "light-green" => AnsiColors::BrightGreen,
            "light-yellow" => AnsiColors::BrightYellow,
            "light-blue" => AnsiColors::BrightBlue,
            "light-magenta" => AnsiColors::BrightMagenta,
            "light-cyan" => AnsiColors::BrightCyan,
            "light-gray" => AnsiColors::White,
            "white" => AnsiColors::BrightWhite,
            _ => return None,
        };
        Some(Self::Ansi(ansi))
    }

    /// An RGB approximation, used when blending colours.
    fn rgb(self) -> (u8, u8, u8) {
        match self {
            Self::Rgb(r, g, b) => (r, g, b),
            Self::Ansi(ansi) => match ansi {
                AnsiColors::Black => (0, 0, 0),
                AnsiColors::Red => (205, 49, 49),
                AnsiColors::Green => (13, 188, 121),
                AnsiColors::Yellow => (229, 229, 16),
                AnsiColors::Blue => (36, 114, 200),
                AnsiColors::Magenta => (188, 63, 188),
                AnsiColors::Cyan => (17, 168, 205),
                AnsiColors::White => (229, 229, 229),
                AnsiColors::BrightBlack => (102, 102, 102),
                AnsiColors::BrightRed => (241, 76, 76),
                AnsiColors::BrightGreen => (35, 209, 139),
                AnsiColors::BrightYellow => (245, 245, 67),
                AnsiColors::BrightBlue => (59, 142, 234),
                AnsiColors::BrightMagenta => (214, 112, 214),
                AnsiColors::BrightCyan => (41, 184, 219),
                AnsiColors::BrightWhite => (255, 255, 255),
                AnsiColors::Default => (128, 128, 128),
            },
        }
    }

    fn dyn_color(self) -> DynColors {
        match self {
            Self::Rgb(r, g, b) => DynColors::Rgb(r, g, b),
            Self::Ansi(ansi) => DynColors::Ansi(ansi),
        }
    }
}

/// Mix `amount` of `top` into `base`.
fn blend(base: (u8, u8, u8), top: (u8, u8, u8), amount: f32) -> Color {
    let mix = |b: u8, t: u8| (b as f32 + (t as f32 - b as f32) * amount).round() as u8;
    Color::Rgb(
        mix(base.0, top.0),
        mix(base.1, top.1),
        mix(base.2, top.2),
    )
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct ScopeStyle {
    fg: Option<Color>,
    bg: Option<Color>,
    bold: bool,
    italic: bool,
    underline: bool,
    dim: bool,
    strikethrough: bool,
}

impl ScopeStyle {
    /// Apply `other` on top of this style.
    fn patch(self, other: Self) -> Self {
        Self {
            fg: other.fg.or(self.fg),
            bg: other.bg.or(self.bg),
            bold: self.bold || other.bold,
            italic: self.italic || other.italic,
            underline: self.underline || other.underline,
            dim: self.dim || other.dim,
            strikethrough: self.strikethrough || other.strikethrough,
        }
    }

    fn to_style(self) -> Style {
        let mut style = Style::new();
        if let Some(fg) = self.fg {
            style = style.color(fg.dyn_color());
        }
        if let Some(bg) = self.bg {
            style = style.on_color(bg.dyn_color());
        }
        if self.bold {
            style = style.bold();
        }
        if self.italic {
            style = style.italic();
        }
        if self.underline {
            style = style.underline();
        }
        if self.dim {
            style = style.dimmed();
        }
        if self.strikethrough {
            style = style.strikethrough();
        }
        style
    }
}

/// How prominently to show a span's background.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Emphasis {
    /// An unchanged line: no background.
    None,
    /// Part of a changed line.
    Line,
    /// A changed region within a line that is otherwise unchanged.
    Token,
}

#[derive(Debug)]
pub(crate) struct Theme {
    styles: DftHashMap<String, ScopeStyle>,
    text: ScopeStyle,
    minus_fg: Color,
    plus_fg: Color,
    minus_line_bg: Color,
    plus_line_bg: Color,
    minus_token_bg: Color,
    plus_token_bg: Color,
}

/// Capture names used by bundled highlight queries (which often
/// follow nvim-treesitter conventions), mapped to the nearest Helix
/// scope.
fn helix_alias(scope: &str) -> Option<&'static str> {
    Some(match scope {
        "property" | "field" | "variable.member" => "variable.other.member",
        "parameter" => "variable.parameter",
        "number" => "constant.numeric",
        "float" | "number.float" => "constant.numeric.float",
        "boolean" => "constant.builtin.boolean",
        "character" => "constant.character",
        "escape" | "string.escape" => "constant.character.escape",
        "string.regex" => "string.regexp",
        "method" => "function.method",
        "macro" => "function.macro",
        "include" | "keyword.import" => "keyword.control.import",
        "repeat" | "keyword.repeat" => "keyword.control.repeat",
        "conditional" | "keyword.conditional" => "keyword.control.conditional",
        "exception" | "keyword.exception" => "keyword.control.exception",
        "keyword.return" => "keyword.control.return",
        "keyword.coroutine" => "keyword.control",
        "keyword.modifier" | "storageclass" | "type.qualifier" => "keyword.storage.modifier",
        "keyword.type" => "keyword.storage.type",
        "type.definition" => "type",
        "module" => "namespace",
        "delimiter" => "punctuation.delimiter",
        "text.title" => "markup.heading",
        "text.literal" => "markup.raw",
        "text.uri" => "markup.link.url",
        "text.reference" => "markup.link.text",
        "text.emphasis" => "markup.italic",
        "text.strong" => "markup.bold",
        _ => return None,
    })
}

impl Theme {
    /// Load a Helix theme. `spec` is a theme name (searched for in
    /// the Helix config and runtime directories), a path to a theme
    /// file, or `helix` to use the theme set in Helix's config.toml.
    pub(crate) fn load(spec: &str, dark_background: bool) -> Result<Self, String> {
        let spec = if spec == "helix" {
            helix_configured_theme(dark_background)?
        } else {
            spec.to_owned()
        };

        let table = load_table(&spec, 0)?;
        Ok(Self::from_table(&table, dark_background))
    }

    fn from_table(table: &toml::Table, dark_background: bool) -> Self {
        let empty = toml::Table::new();
        let palette = match table.get("palette") {
            Some(toml::Value::Table(palette)) => palette,
            _ => &empty,
        };

        let mut styles = DftHashMap::default();
        for (scope, value) in table {
            if scope == "palette" {
                continue;
            }
            if let Some(style) = parse_style(value, palette) {
                styles.insert(scope.clone(), style);
            }
        }

        let text = styles.get("ui.text").copied().unwrap_or_default();
        let text = ScopeStyle {
            fg: text.fg,
            ..ScopeStyle::default()
        };

        let background = styles
            .get("ui.background")
            .and_then(|s| s.bg)
            .map(|c| c.rgb())
            .unwrap_or(if dark_background {
                (30, 30, 30)
            } else {
                (255, 255, 255)
            });

        let minus_fg = styles
            .get("diff.minus")
            .and_then(|s| s.fg)
            .unwrap_or(Color::Rgb(255, 85, 85));
        let plus_fg = styles
            .get("diff.plus")
            .and_then(|s| s.fg)
            .unwrap_or(Color::Rgb(80, 250, 123));

        let (line_amount, token_amount) = if dark_background {
            (0.12, 0.30)
        } else {
            (0.10, 0.25)
        };

        // Bright greens (like Dracula's) give a pale, minty
        // background. Use a deeper, more saturated green instead, with
        // a slightly larger blend amount to keep it visible.
        let plus_bg_source = {
            let (r, g, b) = plus_fg.rgb();
            let scale = |c: u8, k: f32| (c as f32 * k).round() as u8;
            (scale(r, 0.2), scale(g, 0.65), scale(b, 0.3))
        };
        let (plus_line_amount, plus_token_amount) = (line_amount * 1.8, token_amount * 1.4);

        Self {
            minus_line_bg: blend(background, minus_fg.rgb(), line_amount),
            plus_line_bg: blend(background, plus_bg_source, plus_line_amount),
            minus_token_bg: blend(background, minus_fg.rgb(), token_amount),
            plus_token_bg: blend(background, plus_bg_source, plus_token_amount),
            minus_fg,
            plus_fg,
            styles,
            text,
        }
    }

    /// Find the style for `scope`, falling back to less specific
    /// scopes: `function.method.call`, then `function.method`, then
    /// `function`.
    fn lookup(&self, scope: &str) -> Option<ScopeStyle> {
        let mut name = scope;
        loop {
            if let Some(style) = self.styles.get(name) {
                return Some(*style);
            }
            if let Some(alias) = helix_alias(name) {
                if let Some(style) = self.lookup(alias) {
                    return Some(style);
                }
            }
            name = &name[..name.rfind('.')?];
        }
    }

    /// The style for text with highlight `scope`, shown with the
    /// given `emphasis` on `side`.
    pub(crate) fn style(
        &self,
        scope: Option<&str>,
        syntax_highlight: bool,
        side: Side,
        emphasis: Emphasis,
    ) -> Style {
        let mut style = if syntax_highlight {
            let scope_style = scope.and_then(|s| self.lookup(s)).unwrap_or_default();
            // Ignore scope backgrounds, we use the background to
            // show changes.
            self.text.patch(ScopeStyle {
                bg: None,
                ..scope_style
            })
        } else {
            ScopeStyle::default()
        };

        style.bg = match (emphasis, side) {
            (Emphasis::None, _) => None,
            (Emphasis::Line, Side::Left) => Some(self.minus_line_bg),
            (Emphasis::Line, Side::Right) => Some(self.plus_line_bg),
            (Emphasis::Token, Side::Left) => Some(self.minus_token_bg),
            (Emphasis::Token, Side::Right) => Some(self.plus_token_bg),
        };

        style.to_style()
    }

    /// The style for whitespace and padding on a changed line.
    pub(crate) fn line_style(&self, side: Side) -> Style {
        let bg = match side {
            Side::Left => self.minus_line_bg,
            Side::Right => self.plus_line_bg,
        };
        Style::new().on_color(bg.dyn_color())
    }

    /// The style for line numbers of changed lines.
    pub(crate) fn line_number_style(&self, side: Side) -> Style {
        let fg = match side {
            Side::Left => self.minus_fg,
            Side::Right => self.plus_fg,
        };
        Style::new().color(fg.dyn_color()).bold()
    }
}

fn resolve_color(value: &toml::Value, palette: &toml::Table) -> Option<Color> {
    let name = value.as_str()?;
    if let Some(toml::Value::String(color)) = palette.get(name) {
        return Color::parse(color);
    }
    Color::parse(name)
}

fn parse_style(value: &toml::Value, palette: &toml::Table) -> Option<ScopeStyle> {
    match value {
        // `"scope" = "colour"` is shorthand for a foreground colour.
        toml::Value::String(_) => Some(ScopeStyle {
            fg: resolve_color(value, palette),
            ..ScopeStyle::default()
        }),
        toml::Value::Table(table) => {
            let mut style = ScopeStyle {
                fg: table.get("fg").and_then(|v| resolve_color(v, palette)),
                bg: table.get("bg").and_then(|v| resolve_color(v, palette)),
                ..ScopeStyle::default()
            };

            if let Some(toml::Value::Array(modifiers)) = table.get("modifiers") {
                for modifier in modifiers.iter().filter_map(|m| m.as_str()) {
                    match modifier {
                        "bold" => style.bold = true,
                        "italic" => style.italic = true,
                        "underlined" => style.underline = true,
                        "dim" => style.dim = true,
                        "crossed_out" => style.strikethrough = true,
                        _ => {}
                    }
                }
            }

            Some(style)
        }
        _ => None,
    }
}

/// Read the theme file for `spec`, merging in any themes it inherits
/// from.
fn load_table(spec: &str, depth: usize) -> Result<toml::Table, String> {
    let path = find_theme_file(spec).ok_or_else(|| {
        format!(
            "Could not find Helix theme '{}'. Pass a theme name, a path to a .toml theme file, or 'helix'.",
            spec
        )
    })?;
    let text = fs::read_to_string(&path)
        .map_err(|e| format!("Could not read theme {}: {}", path.display(), e))?;
    let mut table: toml::Table = text
        .parse()
        .map_err(|e| format!("Could not parse theme {}: {}", path.display(), e))?;

    let parent = match table.remove("inherits") {
        Some(toml::Value::String(parent)) if depth < 8 => parent,
        _ => return Ok(table),
    };

    // Helix's built-in themes (`default`, `base16_default`) are
    // compiled into Helix rather than shipped as files, so a missing
    // parent is not an error.
    let Ok(mut merged) = load_table(&parent, depth + 1) else {
        return Ok(table);
    };

    let child_palette = match table.remove("palette") {
        Some(toml::Value::Table(palette)) => palette,
        _ => toml::Table::new(),
    };
    let palette = merged
        .entry("palette")
        .or_insert_with(|| toml::Value::Table(toml::Table::new()));
    if let toml::Value::Table(palette) = palette {
        palette.extend(child_palette);
    }
    merged.extend(table);

    Ok(merged)
}

fn config_dir() -> Option<PathBuf> {
    if let Some(dir) = env::var_os("XDG_CONFIG_HOME") {
        return Some(PathBuf::from(dir));
    }
    env::var_os("HOME").map(|home| PathBuf::from(home).join(".config"))
}

/// Directories that may contain Helix themes, in priority order.
fn theme_dirs() -> Vec<PathBuf> {
    let mut dirs = vec![];

    if let Some(config) = config_dir() {
        dirs.push(config.join("helix").join("themes"));
    }
    if let Some(runtime) = env::var_os("HELIX_RUNTIME") {
        dirs.push(PathBuf::from(runtime).join("themes"));
    }
    if let Some(config) = config_dir() {
        dirs.push(config.join("helix").join("runtime").join("themes"));
    }

    // Find the runtime directory next to the installed hx binary.
    if let Some(path) = env::var_os("PATH") {
        for dir in env::split_paths(&path) {
            let Ok(hx) = dir.join("hx").canonicalize() else {
                continue;
            };
            if let Some(bin_dir) = hx.parent() {
                dirs.push(bin_dir.join("runtime").join("themes"));
                dirs.push(bin_dir.join("../libexec/runtime/themes"));
                dirs.push(bin_dir.join("../share/helix/runtime/themes"));
                dirs.push(bin_dir.join("../lib/helix/runtime/themes"));
            }
            break;
        }
    }

    for dir in [
        "/usr/share/helix/runtime/themes",
        "/usr/lib/helix/runtime/themes",
        "/usr/local/share/helix/runtime/themes",
        "/opt/homebrew/opt/helix/libexec/runtime/themes",
    ] {
        dirs.push(PathBuf::from(dir));
    }

    dirs
}

fn find_theme_file(spec: &str) -> Option<PathBuf> {
    if spec.ends_with(".toml") || spec.contains(std::path::MAIN_SEPARATOR) {
        let path = Path::new(spec);
        return path.is_file().then(|| path.to_owned());
    }

    theme_dirs()
        .into_iter()
        .map(|dir| dir.join(format!("{}.toml", spec)))
        .find(|path| path.is_file())
}

/// The theme name set in Helix's config.toml.
fn helix_configured_theme(dark_background: bool) -> Result<String, String> {
    let path = config_dir()
        .map(|dir| dir.join("helix").join("config.toml"))
        .ok_or("Could not find the Helix config directory")?;
    let text = fs::read_to_string(&path)
        .map_err(|e| format!("Could not read {}: {}", path.display(), e))?;
    let config: toml::Table = text
        .parse()
        .map_err(|e| format!("Could not parse {}: {}", path.display(), e))?;

    let theme = match config.get("theme") {
        Some(toml::Value::String(name)) => Some(name.clone()),
        // Helix also accepts { light = "...", dark = "...", fallback = "..." }.
        Some(toml::Value::Table(variants)) => {
            let key = if dark_background { "dark" } else { "light" };
            variants
                .get(key)
                .or_else(|| variants.get("fallback"))
                .and_then(|v| v.as_str())
                .map(|s| s.to_owned())
        }
        _ => None,
    };

    theme.ok_or_else(|| {
        format!(
            "{} does not set a theme. Helix's default theme is built in, so pass a theme name instead.",
            path.display()
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn theme(src: &str) -> Theme {
        Theme::from_table(&src.parse().unwrap(), true)
    }

    #[test]
    fn test_lookup_falls_back_to_parent_scope() {
        let theme = theme(
            r##"
            "function" = "green"
            "keyword.control" = { fg = "pink", modifiers = ["bold"] }
            [palette]
            pink = "#ff79c6"
            "##,
        );

        assert_eq!(
            theme.lookup("function.method.call").unwrap().fg,
            Some(Color::Ansi(AnsiColors::Green))
        );
        let keyword = theme.lookup("keyword.control.repeat").unwrap();
        assert_eq!(keyword.fg, Some(Color::Rgb(0xff, 0x79, 0xc6)));
        assert!(keyword.bold);
        assert_eq!(theme.lookup("variable"), None);
    }

    #[test]
    fn test_lookup_aliases() {
        let theme = theme(
            r##"
            "string" = "yellow"
            "constant.character.escape" = "magenta"
            "variable.other.member" = "cyan"
            "##,
        );

        assert_eq!(
            theme.lookup("string.escape").unwrap().fg,
            Some(Color::Ansi(AnsiColors::Magenta))
        );
        assert_eq!(
            theme.lookup("property").unwrap().fg,
            Some(Color::Ansi(AnsiColors::Cyan))
        );
    }

    #[test]
    fn test_blend() {
        assert_eq!(blend((0, 0, 0), (200, 100, 50), 0.5), Color::Rgb(100, 50, 25));
    }
}
