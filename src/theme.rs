//! The dark color scheme: calm editor colors, with blue, green and grey
//! bands for modified, inserted and deleted lines.

use ratatui::style::Color;

use crate::model::BlockKind;

pub const fn rgb(hex: u32) -> Color {
    Color::Rgb((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
}

pub struct DiffColors {
    /// Background of a changed line.
    pub line: Color,
    /// Background of the changed words inside a line.
    pub inline: Color,
    /// Fill of the connector band between the editors.
    pub band: Color,
    /// Mark on the scrollbar.
    pub marker: Color,
}

pub const EDITOR_BG: Color = rgb(0x1e1f22);
pub const EDITOR_FG: Color = rgb(0xbcbec4);
pub const LINE_NUMBER: Color = rgb(0x4b5059);
pub const LINE_NUMBER_CHANGED: Color = rgb(0x8c8f96);

pub const PANEL_BG: Color = rgb(0x2b2d30);
pub const PANEL_FG: Color = rgb(0xdfe1e5);
pub const PANEL_DIM: Color = rgb(0x6f737a);
pub const PANEL_BORDER: Color = rgb(0x393b40);
pub const SELECTION_BG: Color = rgb(0x2e436e);
pub const SELECTION_BG_INACTIVE: Color = rgb(0x43454a);
pub const ACCENT: Color = rgb(0x548af7);

pub const HEADER_BG: Color = rgb(0x26282c);
pub const HEADER_FG: Color = rgb(0x9da0a8);

pub const SCROLL_TRACK: Color = rgb(0x1e1f22);
pub const SCROLL_THUMB: Color = rgb(0x3d3f43);

pub const STATUS_MODIFIED: Color = rgb(0x6c95eb);
pub const STATUS_ADDED: Color = rgb(0x73bd79);
pub const STATUS_DELETED: Color = rgb(0x868a91);
pub const STATUS_UNTRACKED: Color = rgb(0xd18a6a);
pub const STATUS_CONFLICT: Color = rgb(0xe5c07b);

/// A new or deleted file, shown alone: a light green or red tint behind
/// its lines, lighter than a changed line's, and a label in its header.
pub const NEW_FILE_BG: Color = rgb(0x232d26);
pub const DELETED_FILE_BG: Color = rgb(0x2c2325);
pub const LABEL_FG: Color = rgb(0x1e1f22);
pub const LABEL_DELETED: Color = rgb(0xdb5c5c);

/// Invisible characters in code, shown as a name on an amber patch.
pub const INVISIBLE_FG: Color = rgb(0x1e1f22);
pub const INVISIBLE_BG: Color = rgb(0xe5a54b);

pub const MODIFIED: DiffColors = DiffColors {
    line: rgb(0x273a52),
    inline: rgb(0x3a5679),
    band: rgb(0x273a52),
    marker: rgb(0x4a6fa0),
};
pub const INSERTED: DiffColors = DiffColors {
    line: rgb(0x263c2d),
    inline: rgb(0x385a41),
    band: rgb(0x263c2d),
    marker: rgb(0x4b8656),
};
pub const DELETED: DiffColors = DiffColors {
    line: rgb(0x3c3e42),
    inline: rgb(0x55585d),
    band: rgb(0x3c3e42),
    marker: rgb(0x6d7177),
};

pub fn colors(kind: BlockKind) -> &'static DiffColors {
    match kind {
        BlockKind::Insert => &INSERTED,
        BlockKind::Delete => &DELETED,
        BlockKind::Modify => &MODIFIED,
    }
}

/// Syntax colors: (TextMate scope selectors, color, italic, bold).
pub const SYNTAX: &[(&str, u32, bool, bool)] = &[
    (
        "comment, punctuation.definition.comment",
        0x7a7e85,
        false,
        false,
    ),
    (
        "comment.block.documentation, comment.line.documentation",
        0x5f826b,
        true,
        false,
    ),
    (
        "keyword, storage, storage.type, storage.modifier, constant.language, variable.language, \
         support.type.primitive, keyword.operator.new, keyword.operator.word, keyword.other, \
         keyword.declaration, entity.name.tag.yaml",
        0xcf8e6d,
        false,
        false,
    ),
    ("keyword.operator, punctuation", 0xbcbec4, false, false),
    (
        "string, punctuation.definition.string",
        0x6aab73,
        false,
        false,
    ),
    ("string.regexp", 0x42c3d4, false, false),
    ("constant.numeric", 0x2aacb8, false, false),
    (
        "constant.character.escape, constant.other.placeholder",
        0xcf8e6d,
        false,
        false,
    ),
    (
        "entity.name.function, support.function, meta.function-call.identifier, \
         variable.function, entity.name.method",
        0x56a8f5,
        false,
        false,
    ),
    (
        "variable.other.property, variable.other.member, variable.other.object.property, \
         support.variable.property, meta.object-literal.key, support.type.property-name, \
         meta.mapping.key string, entity.name.variable.field, variable.other.readwrite.instance",
        0xc77dbb,
        false,
        false,
    ),
    (
        "variable.other.constant.property, variable.other.enummember, constant.other.enum, \
         entity.name.constant",
        0xc77dbb,
        true,
        false,
    ),
    (
        "meta.annotation, storage.type.annotation, punctuation.definition.annotation, \
         entity.name.decorator, meta.decorator, punctuation.decorator, variable.annotation",
        0xb3ae60,
        false,
        false,
    ),
    (
        "entity.name.tag, punctuation.definition.tag",
        0xd5b778,
        false,
        false,
    ),
    ("entity.other.attribute-name", 0xbababa, false, false),
    ("markup.heading, entity.name.section", 0xcf8e6d, false, true),
    ("markup.bold", 0xbcbec4, false, true),
    ("markup.italic", 0xbcbec4, true, false),
    ("markup.raw, markup.inline.raw", 0x6aab73, false, false),
    ("markup.underline.link", 0x548af7, false, false),
    ("markup.inserted", 0x73bd79, false, false),
    ("markup.deleted", 0xf75464, false, false),
    (
        "support.constant.color, constant.other.color",
        0x6aab73,
        false,
        false,
    ),
    ("keyword.other.unit", 0x2aacb8, false, false),
];
