// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

// cSpell: ignore bidi

use super::shaping::paragraph_ranges;
use super::*;

fn paragraphs(text: &str) -> Vec<&str> {
    paragraph_ranges(text).map(|r| &text[r]).collect()
}

fn layout_text_with_options(text: &str, options: LayoutOptions) -> Layout {
    layout_text_with_builder(text, super::shaping::plain_builder_for_tests(), options)
}

// Don't load system fonts: that goes through fontconfig FFI, which Miri
// can't execute. Use the bundled Inter font instead.
fn test_font_context() -> parley::FontContext {
    let mut font_ctx = parley::FontContext {
        collection: fontique::Collection::new(fontique::CollectionOptions {
            system_fonts: false,
            ..Default::default()
        }),
        source_cache: Default::default(),
    };
    let data = include_bytes!("../../../common/sharedfontique/Inter-VariableFont.ttf");
    let families = font_ctx.collection.register_fonts(fontique::Blob::new(Arc::new(data)), None);
    font_ctx.collection.set_generic_families(
        fontique::GenericFamily::SansSerif,
        families.iter().map(|(id, _)| *id),
    );
    font_ctx
}

fn layout_text_with_builder(
    text: &str,
    builder: super::shaping::LayoutWithoutLineBreaksBuilder,
    options: LayoutOptions,
) -> Layout {
    let mut font_ctx = test_font_context();
    let paragraphs = create_text_paragraphs(
        &builder,
        &mut font_ctx,
        PlainOrStyledText::Plain(text.into()),
        Color::default(),
    );
    layout(&builder, &mut font_ctx, paragraphs, ScaleFactor::new(1.0), options, None)
}

fn layout_text(text: &str) -> Layout {
    layout_text_with_options(text, LayoutOptions::default())
}

fn visual_line_count(text: &str) -> usize {
    layout_text(text).paragraphs.iter().map(|p| p.layout.lines().len()).sum()
}

#[test]
fn a_character_no_sans_serif_font_has_is_drawn_from_the_emoji_family() {
    // The screenshot tests' fonts: their Noto Sans lacks the black circle, which their one-glyph Noto
    // Sans Symbols 2 has, here standing for the platform's emoji font.
    let mut font_ctx = parley::FontContext {
        collection: fontique::Collection::new(fontique::CollectionOptions {
            system_fonts: false,
            ..Default::default()
        }),
        source_cache: Default::default(),
    };
    for (data, generic) in [
        (
            &include_bytes!("../../../../tests/screenshots/fonts/NotoSans-Regular.ttf")[..],
            fontique::GenericFamily::SansSerif,
        ),
        (
            &include_bytes!("../../../../tests/screenshots/fonts/NotoSansSymbols2-Regular.ttf")[..],
            fontique::GenericFamily::Emoji,
        ),
    ] {
        let families =
            font_ctx.collection.register_fonts(fontique::Blob::new(Arc::new(data)), None);
        font_ctx.collection.set_generic_families(generic, families.iter().map(|(id, _)| *id));
    }
    let builder = super::shaping::LayoutWithoutLineBreaksBuilder::new(
        Some(FontRequest::default()),
        TextWrap::NoWrap,
        None,
        ScaleFactor::new(1.0),
    );
    let text = PlainOrStyledText::Plain("a\u{25CF}".into());
    let paragraphs = create_text_paragraphs(&builder, &mut font_ctx, text, Color::default());
    let options = LayoutOptions::default();
    let layout = layout(&builder, &mut font_ctx, paragraphs, ScaleFactor::new(1.0), options, None);
    let mut glyphs = Vec::new();
    for line in layout.paragraphs.iter().flat_map(|p| p.layout.lines()) {
        for item in line.items() {
            if let parley::PositionedLayoutItem::GlyphRun(run) = item {
                glyphs.extend(run.glyphs().map(|glyph| glyph.id));
            }
        }
    }
    // Glyph 0 is a font's .notdef, the box drawn for a character it lacks.
    assert_eq!(glyphs.len(), 2, "{glyphs:?}");
    assert!(glyphs.iter().all(|id| *id != 0), "{glyphs:?}");
}

#[test]
fn bidi_selection_spans_are_ascending_in_x() {
    // The segment walk in `draw_glyph_run_with_selection` steps through a line's spans left to
    // right, so they have to arrive ascending in x. A bidi line is where that could plausibly
    // break: a logically contiguous selection reaching into an RTL run maps to several
    // disjoint visual rects, and the second one can be the *leftmost* on screen.
    let text = "abc\u{5d0}\u{5d1}\u{5d2}def";
    let layout = layout_text(text);
    let mut saw_line_with_several_spans = false;
    for start in [0, 2, 3, 4] {
        for end in [4, 6, 8, text.len()] {
            if start >= end {
                continue;
            }
            let spans = layout.selection_geometry(
                start..end,
                &(PhysicalLength::new(f32::NEG_INFINITY)..PhysicalLength::new(f32::INFINITY)),
            );
            saw_line_with_several_spans |= spans.0.len() > 1;
            for pair in spans.0.windows(2) {
                let (left, right) = (&pair[0], &pair[1]);
                if (left.paragraph, left.line) != (right.paragraph, right.line) {
                    continue;
                }
                assert!(
                    left.x().start <= right.x().start,
                    "spans of {start}..{end} are out of order: {:?} before {:?}",
                    left.x(),
                    right.x()
                );
            }
        }
    }
    // Otherwise the ranges above stopped producing a split line and this proves nothing.
    assert!(saw_line_with_several_spans, "expected a bidi selection to split into spans");
}

#[test]
fn test_text_line_height_matches_shaped_single_line() {
    for (pixel_size, line_height_factor) in [(12.0, None), (25.5, None), (12.0, Some(1.5))] {
        let font_request = FontRequest {
            pixel_size: Some(LogicalLength::new(pixel_size)),
            line_height_factor,
            ..Default::default()
        };
        let builder = super::shaping::LayoutWithoutLineBreaksBuilder::new(
            Some(font_request.clone()),
            TextWrap::NoWrap,
            None,
            ScaleFactor::new(1.0),
        );
        let shaped = layout_text_with_builder("Hello world", builder, LayoutOptions::default());
        let fast = text_line_height(&mut test_font_context(), &font_request).unwrap();
        assert!(
            (shaped.height.get() - fast.get()).abs() < 0.01,
            "shaped {} != estimated {} (size {pixel_size}, factor {line_height_factor:?})",
            shaped.height.get(),
            fast.get(),
        );
    }
}

#[test]
fn a_list_items_wrapped_lines_stand_under_its_words_not_its_marker() {
    let mut font_ctx = test_font_context();
    let styled = |text: &str| {
        PlainOrStyledText::Styled(crate::styled_text::StyledText {
            paragraphs: [i_slint_common::styled_text::StyledTextParagraph {
                text: text.into(),
                formatting: Default::default(),
                links: Default::default(),
            }]
            .into(),
        })
    };
    let offsets = |text: &str, font_ctx: &mut parley::FontContext| {
        let builder = super::shaping::wrap_builder_for_tests();
        let mut paragraphs =
            create_text_paragraphs(&builder, font_ctx, styled(text), Color::default());
        let layout = &mut paragraphs[0].layout;
        layout.break_all_lines(Some(100.));
        layout.align(parley::Alignment::Start, Default::default());
        layout.lines().map(|line| line.metrics().offset).collect::<Vec<_>>()
    };
    let words = "one two three four five six seven eight nine ten";

    let bullet = offsets(&alloc::format!("• {words}"), &mut font_ctx);
    assert!(bullet.len() > 1, "{bullet:?}");
    assert_eq!(bullet[0], 0.);
    assert!(bullet[1..].iter().all(|offset| *offset > 0. && *offset == bullet[1]), "{bullet:?}");

    // A number's marker is as wide as it is, and a nested item's starts further in.
    let number = offsets(&alloc::format!("12. {words}"), &mut font_ctx);
    assert!(number[1] > bullet[1], "{number:?}");
    let nested = offsets(&alloc::format!("    ◦ {words}"), &mut font_ctx);
    assert!(nested[1] > bullet[1], "{nested:?}");

    // Words that are no list item's wrap flush, and a plain text's too, whatever it starts with.
    let words = offsets(words, &mut font_ctx);
    assert!(words.len() > 1 && words.iter().all(|offset| *offset == 0.), "{words:?}");
    let builder = super::shaping::wrap_builder_for_tests();
    let plain = PlainOrStyledText::Plain("• one two three four five six seven eight".into());
    let mut paragraphs = create_text_paragraphs(&builder, &mut font_ctx, plain, Color::default());
    let layout = &mut paragraphs[0].layout;
    layout.break_all_lines(Some(100.));
    layout.align(parley::Alignment::Start, Default::default());
    assert!(layout.lines().all(|line| line.metrics().offset == 0.));
}

#[test]
fn a_plain_texts_line_that_looks_like_a_list_item_does_not_indent_the_next() {
    // A styled text made from "1. yes" and "2. Packet" on two lines once indented its second line
    // by the first's marker, as one list item's wrapped line, and wrapped it at the width they fit.
    let mut font_ctx = test_font_context();
    let text = crate::styled_text::StyledText::from_plain_text("1. yes\n2. Packet");
    assert_eq!(crate::styled_text::get_raw_text(&text), "1. yes\n2. Packet");
    let builder = super::shaping::wrap_builder_for_tests();
    let plain = PlainOrStyledText::Styled(text);
    let mut paragraphs = create_text_paragraphs(&builder, &mut font_ctx, plain, Color::default());
    assert_eq!(paragraphs.len(), 2);
    for paragraph in &mut paragraphs {
        paragraph.layout.break_all_lines(Some(1000.));
        paragraph.layout.align(parley::Alignment::Start, Default::default());
        let offsets: Vec<f32> = paragraph.layout.lines().map(|line| line.metrics().offset).collect();
        assert_eq!(offsets, [0.], "one line each, flush");
    }
}

#[test]
fn test_crlf_line_count() {
    assert_eq!(visual_line_count("hello\r\nworld"), visual_line_count("hello\nworld"));
    assert_eq!(visual_line_count("hello\r\nworld"), 2);
}

#[test]
fn test_cursor_between_cr_and_lf() {
    // The cursor can land between the '\r' and the '\n' (e.g. moving left from the start of
    // the next line); it draws at the end of the preceding paragraph, like on the '\r'.
    let layout = layout_text("hello\r\nworld");
    let cursor_width = PhysicalLength::new(1.0);
    let downstream = crate::items::TextCursorAffinity::NextCharacter;
    assert_eq!(
        layout.cursor_rect_for_byte_offset(6, downstream, cursor_width),
        layout.cursor_rect_for_byte_offset(5, downstream, cursor_width)
    );
    assert_ne!(
        layout.cursor_rect_for_byte_offset(6, downstream, cursor_width),
        layout.cursor_rect_for_byte_offset(0, downstream, cursor_width)
    );
}

#[test]
fn test_cursor_affinity_at_soft_line_break() {
    use crate::items::TextCursorAffinity;

    // Wraps before "wrapping", whose offset is both the end of line 1 and the start of line 2.
    let text = "When the amount of lines - due to wrapping and number of paragraphs";
    let layout = layout_text_with_builder(
        text,
        super::shaping::wrap_builder_for_tests(),
        LayoutOptions { max_width: Some(LogicalLength::new(200.)), ..Default::default() },
    );
    let break_offset = text.find("wrapping").unwrap();
    let line_of = |y: f32| {
        (y / layout.paragraphs[0].layout.lines().next().unwrap().metrics().line_height) as i32
    };

    // Hit-testing past the end of line 1 reports the break offset, upstream.
    let (offset, affinity) = layout.byte_offset_from_point(PhysicalPoint::new(1000., 1.));
    assert_eq!(offset, break_offset);
    assert_eq!(affinity, TextCursorAffinity::PreviousCharacter);

    // The two affinities of that offset resolve to its two visual positions.
    let cursor_width = PhysicalLength::new(1.0);
    let upstream = layout.cursor_rect_for_byte_offset(
        break_offset,
        TextCursorAffinity::PreviousCharacter,
        cursor_width,
    );
    let downstream = layout.cursor_rect_for_byte_offset(
        break_offset,
        TextCursorAffinity::NextCharacter,
        cursor_width,
    );
    assert_eq!(line_of(upstream.origin.y), 0);
    assert_eq!(line_of(downstream.origin.y), 1);
    assert!(upstream.origin.x > downstream.origin.x);
}

#[test]
fn test_paragraph_ranges() {
    assert_eq!(paragraphs(""), [""]);
    assert_eq!(paragraphs("hello"), ["hello"]);
    assert_eq!(paragraphs("hello\nworld"), ["hello", "world"]);
    assert_eq!(paragraphs("hello\n"), ["hello", ""]);
    assert_eq!(paragraphs("\n\n"), ["", "", ""]);
}

#[test]
fn test_paragraph_ranges_crlf() {
    assert_eq!(paragraphs("hello\r\nworld"), ["hello", "world"]);
    assert_eq!(paragraphs("hello\r\n"), ["hello", ""]);
    assert_eq!(paragraphs("\r\n\r\n"), ["", "", ""]);
    assert_eq!(paragraphs("a\r\n\nb"), ["a", "", "b"]);
    // A lone CR stays in the paragraph; parley breaks the line there.
    assert_eq!(paragraphs("hello\rworld"), ["hello\rworld"]);
}

fn layout_with_max_lines(text: &str, max_lines: usize) -> Layout {
    layout_text_with_options(
        text,
        LayoutOptions { max_lines: Some(max_lines), ..LayoutOptions::default() },
    )
}

#[test]
fn test_max_lines_cut_across_paragraphs() {
    // Three paragraphs with one line each; the limit lands on the paragraph boundary.
    let layout = layout_with_max_lines("a\nb\nc", 2);
    assert_eq!(layout.line_limit_cut, Some((1, 0)));
    assert_eq!(layout.visible_paragraphs().len(), 2);

    // Empty paragraphs still synthesize a line that counts towards the limit.
    let layout = layout_with_max_lines("a\n\nb", 2);
    assert_eq!(layout.line_limit_cut, Some((1, 0)));
}

#[test]
fn test_max_lines_cut_within_paragraph() {
    // A lone CR breaks lines within a single paragraph, so the limit lands mid-paragraph.
    let layout = layout_with_max_lines("a\rb\rc", 2);
    assert_eq!(layout.line_limit_cut, Some((0, 1)));
    assert_eq!(layout.visible_paragraphs().len(), 1);
}

#[test]
fn test_max_lines_no_cut_when_all_lines_fit() {
    // The limit only cuts when lines are actually dropped, and layout results (notably the
    // height) are unchanged when it doesn't.
    let unlimited = layout_text("a\nb\nc");
    for max_lines in [3, 4] {
        let layout = layout_with_max_lines("a\nb\nc", max_lines);
        assert_eq!(layout.line_limit_cut, None);
        assert_eq!(layout.visible_paragraphs().len(), 3);
        assert_eq!(layout.height, unlimited.height);
    }
}

#[test]
fn test_max_lines_caps_preferred_width() {
    // The cut lands mid-paragraph (a lone CR breaks lines within one paragraph); the
    // dropped, longer line must not count towards the preferred width, so the layout is
    // exactly as wide as the kept line alone.
    let limited = layout_with_max_lines("ab\rlonger", 1);
    assert_eq!(limited.line_limit_cut, Some((0, 0)));
    assert!(limited.max_width < layout_text("ab\rlonger").max_width);
    assert_eq!(limited.max_width, layout_text("ab").max_width);

    // The per-line width formula used for the cut paragraph mirrors parley's `full_width`;
    // pin the equivalence so a change in parley's formula doesn't silently diverge.
    let unlimited = layout_text("ab\rlonger");
    let per_line_max = unlimited.paragraphs[0]
        .layout
        .lines()
        .map(|line| {
            let metrics = line.metrics();
            metrics.inline_min_coord + metrics.advance
        })
        .fold(0.0f32, f32::max);
    assert_eq!(per_line_max, unlimited.paragraphs[0].layout.full_width());
}

#[test]
fn test_max_lines_below_line_limit() {
    let limited = layout_with_max_lines("a\nb\nc", 2);
    // Within the visible text: hit-testing stays active.
    assert!(!limited.below_line_limit(PhysicalLength::zero()));
    assert!(!limited.below_line_limit(limited.height - PhysicalLength::new(1.0)));
    // At and below the bottom of the last kept line: dropped-line territory.
    assert!(limited.below_line_limit(limited.height));
    assert!(limited.below_line_limit(limited.height + PhysicalLength::new(100.0)));

    // Without an active cut nothing is below the limit, no matter the y.
    let unlimited = layout_text("a\nb\nc");
    assert!(!unlimited.below_line_limit(unlimited.height + PhysicalLength::new(100.0)));

    // paragraph_by_y honors the guard, so no hit-testing consumer sees dropped lines.
    assert!(limited.paragraph_by_y(limited.height).is_none());
    assert!(limited.paragraph_by_y(PhysicalLength::zero()).is_some());
}

#[test]
fn test_max_lines_caps_height() {
    let unlimited = layout_text("a\nb\nc");
    let limited = layout_with_max_lines("a\nb\nc", 1);
    assert!(limited.height < unlimited.height);
    assert!(limited.height > PhysicalLength::zero());
    // The capped height matches the bottom of the last kept line.
    let first_line_bottom = PhysicalLength::new(
        limited.paragraphs[0].layout.lines().next().unwrap().metrics().block_max_coord,
    );
    assert_eq!(limited.height, first_line_bottom);
}

/// Every glyph run of the layout's first line, with what `glyphs_with_elision` keeps of it: the
/// kept glyphs' left and right edges, and the ellipsis's left edge when the run carries it.
fn elided_first_line(layout: &Layout) -> (Vec<(f32, f32)>, Vec<f32>) {
    let line = layout.paragraphs[0].layout.lines().next().expect("a line");
    let runs: Vec<_> = line
        .items()
        .filter_map(|item| match item {
            parley::PositionedLayoutItem::GlyphRun(run) => Some(run),
            parley::PositionedLayoutItem::InlineBox(_) => None,
        })
        .collect();
    let line_start = runs.first().map(|run| run.offset()).unwrap_or_default();
    let (mut kept, mut ellipses) = (Vec::new(), Vec::new());
    for run in &runs {
        let (glyphs, ellipsis) = layout.glyphs_with_elision(run, false, 0.0, line_start);
        kept.extend(glyphs.map(|glyph| (glyph.x, glyph.x + glyph.advance)));
        ellipses.extend(ellipsis.map(|(glyph, _, _)| glyph.x));
    }
    (kept, ellipses)
}

fn elided(text: &str, width: f32, horizontal_align: TextHorizontalAlignment) -> Layout {
    let options = LayoutOptions {
        max_width: Some(LogicalLength::new(width)),
        text_overflow: TextOverflow::Elide,
        horizontal_align,
        ..Default::default()
    };
    layout_text_with_options(text, options)
}

#[test]
fn an_overflowing_right_to_left_line_is_elided_on_the_left() {
    // Parley keeps a right-to-left line's start at the box's right edge, so a line too long for
    // its box starts left of zero; its glyphs used to be drawn there, over whatever stood left of
    // the text, with no ellipsis.
    let width = 60.0;
    for align in [TextHorizontalAlignment::Right, TextHorizontalAlignment::Left] {
        let layout = elided(
            "\u{5d0}\u{5d1}\u{5d2} \u{5d3}\u{5d4}\u{5d5} \u{5d0}\u{5d1}\u{5d2} ABC-DEF-123",
            width,
            align,
        );
        let (kept, ellipses) = elided_first_line(&layout);
        assert!(!kept.is_empty(), "{align:?}: some glyphs are kept");
        for (left, right) in &kept {
            assert!(
                *left >= 0.0 && *right <= width + 0.5,
                "{align:?}: a glyph at {left}..{right} is outside 0..{width}"
            );
        }
        assert_eq!(ellipses.len(), 1, "{align:?}: one ellipsis");
        let first = kept.iter().map(|(left, _)| *left).fold(f32::INFINITY, f32::min);
        assert!(
            ellipses[0] >= 0.0 && ellipses[0] < first,
            "{align:?}: the ellipsis at {} is left of the text at {first}",
            ellipses[0]
        );
    }
}

#[test]
fn an_overflowing_right_to_left_line_with_a_number_is_elided_wherever_the_cut_falls() {
    // A number makes the line several runs. A cut through the last glyph of one leaves that run
    // nothing to keep, and used to leave the line without an ellipsis.
    let text = "\u{5d0}\u{5d1} 1 \u{5d2}\u{5d3} 30 \u{5d4}\u{5d5}\u{5d0}\u{5d1}";
    let whole = elided(text, 1000.0, TextHorizontalAlignment::Right);
    let full = whole.paragraphs[0].layout.full_width();
    let mut width = 30.0;
    while width < full - 1.0 {
        let layout = elided(text, width, TextHorizontalAlignment::Right);
        let (kept, ellipses) = elided_first_line(&layout);
        assert_eq!(ellipses.len(), 1, "one ellipsis in a box {width} wide of {full}");
        assert!(
            ellipses[0] >= -0.5 && kept.iter().all(|(left, _)| *left >= ellipses[0]),
            "the ellipsis at {} is left of the text {kept:?} in a box {width} wide",
            ellipses[0]
        );
        width += 1.0;
    }
}

#[test]
fn an_overflowing_left_to_right_line_is_elided_on_the_right() {
    let width = 60.0;
    let layout = elided("abcdef ghijkl mnopqr", width, TextHorizontalAlignment::Right);
    let (kept, ellipses) = elided_first_line(&layout);
    assert!(
        kept.iter().all(|(left, right)| *left >= 0.0 && *right <= width),
        "glyphs inside the box: {kept:?}"
    );
    assert_eq!(ellipses.len(), 1, "one ellipsis");
    let last = kept.iter().map(|(_, right)| *right).fold(0.0, f32::max);
    assert!(
        ellipses[0] >= last - 0.5,
        "the ellipsis at {} follows the text ending at {last}",
        ellipses[0]
    );
}

#[test]
fn a_right_to_left_line_after_a_number_stands_whole_in_a_left_aligned_box_it_fits() {
    // The space after the number starts the line's right-to-left run. Parley hangs it as the
    // line's trailing whitespace, so a left-aligned line started left of zero, and was elided as
    // if it overflowed, however much room it had.
    let text = "2 \u{5d0}\u{5d1}\u{5d2} \u{5d3}\u{5d4}\u{5d5}";
    let whole = elided(text, 300.0, TextHorizontalAlignment::Right);
    let (whole, _) = elided_first_line(&whole);
    for width in [120.0, 300.0] {
        let layout = elided(text, width, TextHorizontalAlignment::Left);
        let (kept, ellipses) = elided_first_line(&layout);
        assert_eq!(kept.len(), whole.len(), "{width}: every glyph is kept");
        assert!(ellipses.is_empty(), "{width}: nothing is cut off, so no ellipsis");
        let first = kept.iter().map(|(left, _)| *left).fold(f32::INFINITY, f32::min);
        assert!((0.0..1.0).contains(&first), "{width}: the line starts at the left, not at {first}");
    }
}

#[test]
fn the_cursor_at_a_lines_end_stands_at_its_end_in_the_paragraphs_direction() {
    // As in Android's and iOS's fields: past the last character the cursor is drawn at the line's
    // end, right of a left-to-right line and left of a right-to-left one, even where the last
    // characters, here a number after Hebrew, run the other way.
    let cursor_width = PhysicalLength::new(1.0);
    let downstream = crate::items::TextCursorAffinity::NextCharacter;
    for (text, rtl) in [
        ("Pen \u{5d0}\u{5d1}\u{5d2} 12", false),
        ("Pen", false),
        ("Pen ", false),
        ("\u{5d0}\u{5d1}\u{5d2} Pen", true),
        ("\u{5d0}\u{5d1}\u{5d2} 12", true),
    ] {
        let layout = layout_text(text);
        let x = |offset| layout.cursor_rect_for_byte_offset(offset, downstream, cursor_width).origin.x;
        let end = x(text.len());
        for (offset, _) in text.char_indices() {
            let other = x(offset);
            let beyond = if rtl { other < end } else { other > end };
            assert!(!beyond, "{text:?}: the cursor at {offset} ({other}) is past its end ({end})");
        }
    }
}
