//! Fast C++/Arduino syntax highlighter producing egui `LayoutJob`s.

use egui::text::{LayoutJob, TextFormat};
use egui::{Color32, FontId, Stroke};
use std::collections::HashSet;
use std::hash::{Hash, Hasher};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TokenKind {
    Plain,
    Comment,
    String,
    Number,
    Preprocessor,
    Keyword,
    Type,
    Arduino,
    Constant,
    Function,
    Punct,
}

#[derive(Clone, Debug)]
pub struct SyntaxTheme {
    pub plain: Color32,
    pub comment: Color32,
    pub string: Color32,
    pub number: Color32,
    pub preprocessor: Color32,
    pub keyword: Color32,
    pub ty: Color32,
    pub arduino: Color32,
    pub constant: Color32,
    pub function: Color32,
    pub punct: Color32,
    pub error_bg: Color32,
    pub warning_bg: Color32,
    pub search_bg: Color32,
}

impl SyntaxTheme {
    pub fn light() -> Self {
        SyntaxTheme {
            plain: Color32::from_rgb(0x43, 0x4f, 0x54),
            comment: Color32::from_rgb(0x95, 0xa5, 0xa6),
            string: Color32::from_rgb(0x00, 0x5c, 0x5f),
            number: Color32::from_rgb(0x8a, 0x7b, 0x52),
            preprocessor: Color32::from_rgb(0x72, 0x8e, 0x00),
            keyword: Color32::from_rgb(0x00, 0x97, 0x9d),
            ty: Color32::from_rgb(0x00, 0x97, 0x9d),
            arduino: Color32::from_rgb(0xd3, 0x54, 0x00),
            constant: Color32::from_rgb(0x00, 0x97, 0x9d),
            function: Color32::from_rgb(0xd3, 0x54, 0x00),
            punct: Color32::from_rgb(0x43, 0x4f, 0x54),
            error_bg: Color32::from_rgba_unmultiplied(0xda, 0x5b, 0x4a, 0x40),
            warning_bg: Color32::from_rgba_unmultiplied(0xf0, 0xc0, 0x40, 0x40),
            search_bg: Color32::from_rgba_unmultiplied(0xff, 0xd0, 0x00, 0x90),
        }
    }

    pub fn dark() -> Self {
        SyntaxTheme {
            plain: Color32::from_rgb(0xda, 0xe3, 0xe3),
            comment: Color32::from_rgb(0x7f, 0x8c, 0x8d),
            string: Color32::from_rgb(0x7f, 0xcb, 0xcd),
            number: Color32::from_rgb(0xe6, 0xc0, 0x7b),
            preprocessor: Color32::from_rgb(0xc5, 0xe4, 0x78),
            keyword: Color32::from_rgb(0x00, 0xc9, 0xd0),
            ty: Color32::from_rgb(0x00, 0xc9, 0xd0),
            arduino: Color32::from_rgb(0xf3, 0x9c, 0x12),
            constant: Color32::from_rgb(0x00, 0xc9, 0xd0),
            function: Color32::from_rgb(0xf3, 0x9c, 0x12),
            punct: Color32::from_rgb(0xb0, 0xbe, 0xc5),
            error_bg: Color32::from_rgba_unmultiplied(0xda, 0x5b, 0x4a, 0x50),
            warning_bg: Color32::from_rgba_unmultiplied(0xf0, 0xc0, 0x40, 0x40),
            search_bg: Color32::from_rgba_unmultiplied(0xff, 0xd0, 0x00, 0x70),
        }
    }

    fn color(&self, k: TokenKind) -> Color32 {
        match k {
            TokenKind::Plain => self.plain,
            TokenKind::Comment => self.comment,
            TokenKind::String => self.string,
            TokenKind::Number => self.number,
            TokenKind::Preprocessor => self.preprocessor,
            TokenKind::Keyword => self.keyword,
            TokenKind::Type => self.ty,
            TokenKind::Arduino => self.arduino,
            TokenKind::Constant => self.constant,
            TokenKind::Function => self.function,
            TokenKind::Punct => self.punct,
        }
    }
}

const KEYWORDS: &[&str] = &[
    "alignas",
    "alignof",
    "and",
    "asm",
    "auto",
    "break",
    "case",
    "catch",
    "class",
    "const",
    "constexpr",
    "const_cast",
    "continue",
    "decltype",
    "default",
    "delete",
    "do",
    "dynamic_cast",
    "else",
    "enum",
    "explicit",
    "export",
    "extern",
    "false",
    "for",
    "friend",
    "goto",
    "if",
    "inline",
    "mutable",
    "namespace",
    "new",
    "noexcept",
    "not",
    "nullptr",
    "operator",
    "or",
    "private",
    "protected",
    "public",
    "register",
    "reinterpret_cast",
    "return",
    "sizeof",
    "static",
    "static_assert",
    "static_cast",
    "struct",
    "switch",
    "template",
    "this",
    "throw",
    "true",
    "try",
    "typedef",
    "typeid",
    "typename",
    "union",
    "using",
    "virtual",
    "volatile",
    "while",
    "override",
    "final",
    "PROGMEM",
];

const TYPES: &[&str] = &[
    "void", "bool", "boolean", "char", "short", "int", "long", "float", "double", "signed", "unsigned", "byte", "word",
    "String", "size_t", "int8_t", "uint8_t", "int16_t", "uint16_t", "int32_t", "uint32_t", "int64_t", "uint64_t",
    "wchar_t", "array",
];

const CONSTANTS: &[&str] = &[
    "HIGH",
    "LOW",
    "INPUT",
    "OUTPUT",
    "INPUT_PULLUP",
    "INPUT_PULLDOWN",
    "LED_BUILTIN",
    "A0",
    "A1",
    "A2",
    "A3",
    "A4",
    "A5",
    "A6",
    "A7",
    "PI",
    "HALF_PI",
    "TWO_PI",
    "DEG_TO_RAD",
    "RAD_TO_DEG",
    "CHANGE",
    "RISING",
    "FALLING",
    "LSBFIRST",
    "MSBFIRST",
    "DEC",
    "HEX",
    "OCT",
    "BIN",
    "NULL",
    "DEFAULT",
    "EXTERNAL",
    "INTERNAL",
];

const ARDUINO: &[&str] = &[
    "setup",
    "loop",
    "pinMode",
    "digitalWrite",
    "digitalRead",
    "analogRead",
    "analogWrite",
    "analogReference",
    "analogReadResolution",
    "analogWriteResolution",
    "delay",
    "delayMicroseconds",
    "millis",
    "micros",
    "tone",
    "noTone",
    "shiftIn",
    "shiftOut",
    "pulseIn",
    "pulseInLong",
    "attachInterrupt",
    "detachInterrupt",
    "interrupts",
    "noInterrupts",
    "random",
    "randomSeed",
    "map",
    "constrain",
    "min",
    "max",
    "abs",
    "sq",
    "sqrt",
    "pow",
    "sin",
    "cos",
    "tan",
    "bitRead",
    "bitWrite",
    "bitSet",
    "bitClear",
    "bit",
    "highByte",
    "lowByte",
    "Serial",
    "Serial1",
    "Serial2",
    "Serial3",
    "SerialUSB",
    "Wire",
    "SPI",
    "EEPROM",
    "Keyboard",
    "Mouse",
    "begin",
    "end",
    "print",
    "println",
    "available",
    "read",
    "write",
    "peek",
    "flush",
    "parseInt",
    "parseFloat",
    "readString",
    "readStringUntil",
    "setTimeout",
    "isDigit",
    "isAlpha",
    "F",
    "yield",
];

pub struct Highlighter {
    keywords: HashSet<&'static str>,
    types: HashSet<&'static str>,
    constants: HashSet<&'static str>,
    arduino: HashSet<&'static str>,
}

impl Default for Highlighter {
    fn default() -> Self {
        Highlighter {
            keywords: KEYWORDS.iter().copied().collect(),
            types: TYPES.iter().copied().collect(),
            constants: CONSTANTS.iter().copied().collect(),
            arduino: ARDUINO.iter().copied().collect(),
        }
    }
}

impl Highlighter {
    /// Tokenize into (byte range, kind). Ranges cover the whole input.
    pub fn tokens(&self, src: &str) -> Vec<(usize, usize, TokenKind)> {
        let b = src.as_bytes();
        let mut out: Vec<(usize, usize, TokenKind)> = Vec::new();
        let mut i = 0;
        let mut line_start = true;
        let push = |out: &mut Vec<(usize, usize, TokenKind)>, s: usize, e: usize, k: TokenKind| {
            if let Some(last) = out.last_mut()
                && last.2 == k
                && last.1 == s
            {
                last.1 = e;
                return;
            }
            out.push((s, e, k));
        };
        while i < b.len() {
            let c = b[i];
            let start = i;
            if c == b'\n' {
                line_start = true;
                i += 1;
                push(&mut out, start, i, TokenKind::Plain);
                continue;
            }
            if c == b' ' || c == b'\t' || c == b'\r' {
                i += 1;
                push(&mut out, start, i, TokenKind::Plain);
                continue;
            }
            if c == b'/' && b.get(i + 1) == Some(&b'/') {
                while i < b.len() && b[i] != b'\n' {
                    i += 1;
                }
                push(&mut out, start, i, TokenKind::Comment);
                continue;
            }
            if c == b'/' && b.get(i + 1) == Some(&b'*') {
                i += 2;
                while i < b.len() && !(b[i] == b'*' && b.get(i + 1) == Some(&b'/')) {
                    i += 1;
                }
                i = (i + 2).min(b.len());
                push(&mut out, start, i, TokenKind::Comment);
                continue;
            }
            if line_start && c == b'#' {
                // Preprocessor: color the directive, then highlight <header> as string.
                i += 1;
                while i < b.len() && (b[i] == b' ' || b[i] == b'\t') {
                    i += 1;
                }
                while i < b.len() && b[i].is_ascii_alphabetic() {
                    i += 1;
                }
                push(&mut out, start, i, TokenKind::Preprocessor);
                // `#include <...>`
                let rest_start = i;
                while i < b.len() && (b[i] == b' ' || b[i] == b'\t') {
                    i += 1;
                }
                if b.get(i) == Some(&b'<') {
                    push(&mut out, rest_start, i, TokenKind::Plain);
                    let s2 = i;
                    while i < b.len() && b[i] != b'>' && b[i] != b'\n' {
                        i += 1;
                    }
                    if b.get(i) == Some(&b'>') {
                        i += 1;
                    }
                    push(&mut out, s2, i, TokenKind::String);
                } else {
                    i = rest_start;
                }
                line_start = false;
                continue;
            }
            line_start = false;
            if c == b'"' || c == b'\'' {
                i += 1;
                while i < b.len() && b[i] != c && b[i] != b'\n' {
                    if b[i] == b'\\' && i + 1 < b.len() {
                        i += 1;
                    }
                    i += 1;
                }
                if i < b.len() && b[i] == c {
                    i += 1;
                }
                // keep char boundary
                while i < b.len() && !src.is_char_boundary(i) {
                    i += 1;
                }
                push(&mut out, start, i, TokenKind::String);
                continue;
            }
            if c.is_ascii_digit() || (c == b'.' && b.get(i + 1).is_some_and(|d| d.is_ascii_digit())) {
                while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'.' || b[i] == b'\'') {
                    i += 1;
                }
                push(&mut out, start, i, TokenKind::Number);
                continue;
            }
            if c.is_ascii_alphabetic() || c == b'_' {
                while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_') {
                    i += 1;
                }
                let word = &src[start..i];
                let kind = if self.keywords.contains(word) {
                    TokenKind::Keyword
                } else if self.types.contains(word) {
                    TokenKind::Type
                } else if self.constants.contains(word) {
                    TokenKind::Constant
                } else if self.arduino.contains(word) {
                    TokenKind::Arduino
                } else {
                    // identifier followed by '(' => function call/definition
                    let mut j = i;
                    while j < b.len() && (b[j] == b' ' || b[j] == b'\t') {
                        j += 1;
                    }
                    if b.get(j) == Some(&b'(') {
                        TokenKind::Function
                    } else {
                        TokenKind::Plain
                    }
                };
                push(&mut out, start, i, kind);
                continue;
            }
            // punctuation / other (UTF-8 aware)
            let ch_len = src[i..].chars().next().map(|c| c.len_utf8()).unwrap_or(1);
            i += ch_len;
            push(
                &mut out,
                start,
                i,
                if c.is_ascii_punctuation() {
                    TokenKind::Punct
                } else {
                    TokenKind::Plain
                },
            );
        }
        out
    }

    /// Build a layout job. `line_marks` maps 0-based line numbers to a
    /// background color (diagnostics); `matches` are byte ranges to mark.
    pub fn layout_job(
        &self,
        src: &str,
        font: &FontId,
        theme: &SyntaxTheme,
        line_marks: &[(usize, Color32)],
        matches: &[(usize, usize)],
    ) -> LayoutJob {
        let mut job = LayoutJob::default();
        // Line start offsets for marks.
        let mut mark_ranges: Vec<(usize, usize, Color32)> = Vec::new();
        if !line_marks.is_empty() {
            let mut starts = vec![0usize];
            starts.extend(src.match_indices('\n').map(|(i, _)| i + 1));
            for (line, color) in line_marks {
                if let Some(&s) = starts.get(*line) {
                    let e = starts.get(line + 1).copied().unwrap_or(src.len());
                    mark_ranges.push((s, e, *color));
                }
            }
        }
        for (s, e) in matches {
            mark_ranges.push((*s, *e, theme.search_bg));
        }
        mark_ranges.sort_by_key(|m| m.0);
        let bg_at = |pos: usize| -> Color32 {
            // matches take precedence (pushed last with same start → find last)
            let mut c = Color32::TRANSPARENT;
            for (s, e, col) in &mark_ranges {
                if *s > pos {
                    break;
                }
                if pos < *e {
                    c = *col;
                }
            }
            c
        };
        // Split tokens at mark boundaries so backgrounds are exact.
        let mut cuts: Vec<usize> = mark_ranges.iter().flat_map(|(s, e, _)| [*s, *e]).collect();
        cuts.sort_unstable();
        cuts.dedup();
        for (s, e, kind) in self.tokens(src) {
            let mut seg_start = s;
            let first_cut = cuts.partition_point(|&c| c <= s);
            let mut points: Vec<usize> = cuts[first_cut..].iter().copied().take_while(|&c| c < e).collect();
            points.push(e);
            for p in points {
                if p <= seg_start {
                    continue;
                }
                let mut fmt = TextFormat::simple(font.clone(), theme.color(kind));
                if kind == TokenKind::Comment {
                    fmt.italics = true;
                }
                let bg = if mark_ranges.is_empty() {
                    Color32::TRANSPARENT
                } else {
                    bg_at(seg_start)
                };
                fmt.background = bg;
                if bg == theme.error_bg {
                    fmt.underline = Stroke::new(1.0, Color32::from_rgb(0xda, 0x5b, 0x4a));
                }
                job.append(&src[seg_start..p], 0.0, fmt);
                seg_start = p;
            }
        }
        job
    }
}

/// Memoizes the last layout job per editor (keyed by content + decorations).
#[derive(Default)]
pub struct HighlightCache {
    key: u64,
    job: Option<LayoutJob>,
}

impl HighlightCache {
    #[allow(clippy::too_many_arguments)]
    pub fn get(
        &mut self,
        hl: &Highlighter,
        src: &str,
        font: &FontId,
        theme: &SyntaxTheme,
        dark: bool,
        line_marks: &[(usize, Color32)],
        matches: &[(usize, usize)],
    ) -> LayoutJob {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        src.hash(&mut h);
        font.size.to_bits().hash(&mut h);
        dark.hash(&mut h);
        line_marks.hash(&mut h);
        matches.hash(&mut h);
        let key = h.finish();
        if self.key != key || self.job.is_none() {
            self.job = Some(hl.layout_job(src, font, theme, line_marks, matches));
            self.key = key;
        }
        self.job.clone().unwrap()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_cover_input() {
        let hl = Highlighter::default();
        let src =
            "#include <Servo.h>\n// hi\nvoid setup() { int x = 0x1F; Serial.println(\"é\"); }\n/* ü */ char c='a';";
        let toks = hl.tokens(src);
        let mut pos = 0;
        for (s, e, _) in &toks {
            assert_eq!(*s, pos);
            assert!(src.is_char_boundary(*e));
            pos = *e;
        }
        assert_eq!(pos, src.len());
        let kind_of = |w: &str| {
            let i = src.find(w).unwrap();
            toks.iter().find(|(s, e, _)| *s <= i && i < *e).unwrap().2
        };
        assert_eq!(kind_of("void"), TokenKind::Type);
        assert_eq!(kind_of("Serial"), TokenKind::Arduino);
        assert_eq!(kind_of("0x1F"), TokenKind::Number);
        assert_eq!(kind_of("<Servo.h>"), TokenKind::String);
        assert_eq!(kind_of("// hi"), TokenKind::Comment);
    }

    #[test]
    fn layout_job_sections_valid() {
        let hl = Highlighter::default();
        let src = "int a;\nint b;\nint c;\n";
        let job = hl.layout_job(
            src,
            &FontId::monospace(14.0),
            &SyntaxTheme::light(),
            &[(1, Color32::RED)],
            &[(1, 3)],
        );
        let mut pos = 0;
        for s in &job.sections {
            assert_eq!(s.byte_range.start.0, pos);
            pos = s.byte_range.end.0;
        }
        assert_eq!(pos, src.len());
        let line2 = job.sections.iter().find(|s| s.byte_range.start.0 == 7).unwrap();
        assert_eq!(line2.format.background, Color32::RED);
    }
}
