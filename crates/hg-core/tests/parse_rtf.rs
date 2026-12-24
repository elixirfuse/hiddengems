//! RTF regressions: fallback counting, surrogate pairs, paragraph and table breaks,
//! typographic control words, skipped groups. The table and text fixtures are real
//! `textutil -convert rtf` output (macOS 27), trimmed only of repeated cell borders.

use hiddengems_core::contract::Parser;
use hiddengems_core::parse::RtfParser;

fn text(rtf: &str) -> String {
    RtfParser.parse(rtf.as_bytes(), "doc.rtf").unwrap().text
}

#[test]
fn a_hex_escape_is_the_fallback_of_the_unicode_escape_before_it() {
    assert_eq!(text(r"{\rtf1 don\u8217\'92t stop}"), "don\u{2019}t stop");
    // Two-byte fallbacks count per escape, and escaped symbols count as one character.
    assert_eq!(text(r"{\rtf1\uc2 a\u35486\'8c\'ea b}"), "a\u{8a9e} b");
    assert_eq!(text(r"{\rtf1 a\u8216\{b}"), "a\u{2018}b");
}

#[test]
fn a_missing_fallback_never_swallows_the_next_control_word() {
    assert_eq!(text(r"{\rtf1 a\u8212\par b}"), "a\u{2014}\nb");
}

#[test]
fn the_fallback_size_is_scoped_to_its_group() {
    // `\uc0` ends with its group; the outer default of one fallback byte applies again.
    assert_eq!(
        text(r"{\rtf1 {\uc0\u8220 }x\u8221?y}"),
        "\u{201c}x\u{201d}y"
    );
}

#[test]
fn unsigned_codes_and_surrogate_pairs_decode() {
    assert_eq!(text(r"{\rtf1\uc0 \u35486 }"), "\u{8a9e}");
    assert_eq!(text(r"{\rtf1\uc0 \u-30050 }"), "\u{8a9e}");
    assert_eq!(text(r"{\rtf1\uc0 \u55357 \u56832 }"), "\u{1f600}");
    assert_eq!(text(r"{\rtf1 \u-10179?\u-8704?!}"), "\u{1f600}!");
    // A lone half has no character; the text around it survives.
    assert_eq!(text(r"{\rtf1\uc0 a\u55357 b\u56832 c}"), "abc");
}

#[test]
fn an_escaped_line_break_is_a_paragraph_and_a_raw_one_is_nothing() {
    assert_eq!(text("{\\rtf1 one\\\ntwo\\\r\nthree}"), "one\ntwo\nthree");
    assert_eq!(text("{\\rtf1 wrap\nped wo\r\nrd}"), "wrapped word");
}

#[test]
fn cells_rows_pages_and_sections_separate_text() {
    assert_eq!(
        text(r"{\rtf1 a\cell b\cell\row c\cell d\cell\row e\page f\sect g}"),
        "a\tb\nc\td\ne\nf\ng"
    );
}

#[test]
fn typographic_control_words_emit_their_character() {
    assert_eq!(
        text(
            r"{\rtf1 \ldblquote it\rquote s\rdblquote  \lquote x\rquote  1\endash 2\emdash 3 \bullet  y a\_b}"
        ),
        "\u{201c}it\u{2019}s\u{201d} \u{2018}x\u{2019} 1\u{2013}2\u{2014}3 \u{2022} y a-b"
    );
}

#[test]
fn skipped_groups_honor_escaped_braces_and_binary_runs() {
    assert_eq!(text(r"{\rtf1{\info{\title a \{ b}}Body}"), "Body");
    assert_eq!(text(r"{\rtf1{\info{\title a \} b}}Body}"), "Body");
    assert_eq!(text(r"{\rtf1{\pict\bin3 {{{}Body}"), "Body");
    // Noise in a skipped group is not a reason to refuse the document.
    assert_eq!(text(r"{\rtf1{\info{\title \'zz}}Body}"), "Body");
}

#[test]
fn a_utf8_bom_is_accepted() {
    assert_eq!(text("\u{feff}{\\rtf1 Body}"), "Body");
}

#[test]
fn left_and_right_headers_and_footers_stay_out() {
    assert_eq!(
        text(r"{\rtf1{\headerl HL}{\headerr HR}{\footerl FL}{\footerr FR}Body}"),
        "Body"
    );
}

const TEXTUTIL_TEXT: &str = r"{\rtf1\ansi\ansicpg1252\cocoartf2908
\cocoatextscaling0\cocoaplatform0{\fonttbl\f0\fswiss\fcharset0 Helvetica-Light;}
{\colortbl;\red255\green255\blue255;}
{\*\expandedcolortbl;;}
\pard\tx560\tx1120\tx1680\tx2240\tx2800\tx3360\tx3920\tx4480\tx5040\tx5600\tx6160\tx6720\pardirnatural\partightenfactor0

\f0\fs24 \cf0 Line one\
\
Line \'93two\'94 don\'92t	tab \uc0\u35486  \u55357 \u56832 \
Last}";

const TEXTUTIL_TABLE: &str = r"{\rtf1\ansi\ansicpg1252\cocoartf2908
\cocoatextscaling0\cocoaplatform0{\fonttbl\f0\froman\fcharset0 Times-Roman;}
{\colortbl;\red255\green255\blue255;\red0\green0\blue0;}
{\*\expandedcolortbl;;\cssrgb\c0\c0\c0;}
\deftab720
\pard\pardeftab720\sa240\partightenfactor0

\f0\fs24 \cf0 \expnd0\expndtw0\kerning0
\outl0\strokewidth0 \strokec2 First paragraph \'97 don\'92t stop.\
Emoji \uc0\u55357 \u56832  and \u35486 .\

\itap1\trowd \taflags0 \trgaph108\trleft-108 \trbrdrt\brdrnil \trbrdrl\brdrnil \trbrdrr\brdrnil 
\clvertalc \clshdrawnil \clwWidth293\clftsWidth3 \clmart10 \gaph\cellx4320
\clvertalc \clshdrawnil \clwWidth280\clftsWidth3 \clmart10 \gaph\cellx8640
\pard\intbl\itap1\pardeftab720\partightenfactor0
\cf0 A1\cell 
\pard\intbl\itap1\pardeftab720\partightenfactor0
\cf0 B1\cell \row

\itap1\trowd \taflags0 \trgaph108\trleft-108 \trbrdrl\brdrnil \trbrdrt\brdrnil \trbrdrr\brdrnil 
\clvertalc \clshdrawnil \clwWidth293\clftsWidth3 \clmart10 \gaph\cellx4320
\pard\intbl\itap1\pardeftab720\partightenfactor0
\cf0 A2\cell 
\pard\intbl\itap1\pardeftab720\partightenfactor0
\cf0 B2\cell \lastrow\row
\pard\pardeftab720\sa240\partightenfactor0
\cf0 Last \{brace\} \\ done\
}";

#[test]
fn real_textutil_output_keeps_its_paragraphs_and_table() {
    assert_eq!(
        text(TEXTUTIL_TEXT),
        "Line one\n\nLine \u{201c}two\u{201d} don\u{2019}t\ttab \u{8a9e} \u{1f600}\nLast"
    );
    assert_eq!(
        text(TEXTUTIL_TABLE),
        "First paragraph \u{2014} don\u{2019}t stop.\nEmoji \u{1f600} and \u{8a9e}.\n\
         A1\tB1\nA2\tB2\nLast {brace} \\ done"
    );
}

#[test]
fn dos_code_pages_437_and_850_decode_correctly() {
    // 0x82 = é, 0x84 = ä, 0x9B = ¢ (CP437) vs ø (CP850), 0xE1 = ß.
    assert_eq!(text(r"{\rtf1\pc caf\'82 \'84 \'9b \'e1}"), "café ä ¢ ß");
    assert_eq!(text(r"{\rtf1\pca caf\'82 \'84 \'9b \'e1}"), "café ä ø ß");
    assert_eq!(text(r"{\rtf1\ansi\ansicpg437 \'9b}"), "¢");
    assert_eq!(text(r"{\rtf1\ansi\ansicpg850 \'9b}"), "ø");
    // Font-level OEM charset (255 = CP437).
    assert_eq!(
        text(
            r"{\rtf1\ansi\ansicpg1252{\fonttbl{\f0\fmodern\fcharset255 Terminal;}}{\f0 \'82\'9b}}"
        ),
        "é¢"
    );
}
