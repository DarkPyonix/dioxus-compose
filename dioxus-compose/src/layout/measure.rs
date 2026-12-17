//! Text measurement, supplied by the caller.
//!
//! Box layout is Taffy's, run over blitz-dom's styled tree. How wide and how tall a piece of
//! text is, though, is a question for whoever draws it: if the layout and the painter
//! disagree about a label's width, glyphs overlap or leave gaps. So the layout pass asks a
//! [`TextMeasurer`] for every run of text it places, and the answer decides the size of the
//! box that holds it.
//!
//! [`ParleyMeasurer`] is the default and measures with Parley, the shaper blitz-dom itself
//! uses. A measurer backed by the renderer's own text engine plugs in through the same trait.

use std::borrow::Cow;

use crate::html::NodeId;
use crate::paint::display_list::Rgba;
use parley::{
    FontContext, FontFamily, FontStyle, FontWeight, Layout, LayoutContext, LineHeight,
    OverflowWrap as ParleyOverflowWrap, StyleProperty, WordBreak as ParleyWordBreak,
};

/// The font properties that decide how large a run of text is.
#[derive(Clone, Debug, PartialEq)]
pub struct TextStyle {
    /// The `font-family` list in CSS order. Generic families keep their CSS keyword
    /// (`sans-serif`, `monospace`, `system-ui`).
    pub font_family: Vec<String>,
    /// Font size in CSS pixels.
    pub font_size: f32,
    /// Numeric weight, 1 to 1000 (`normal` is 400, `bold` is 700).
    pub font_weight: f32,
    /// `font-style: italic` or `oblique`.
    pub italic: bool,
    /// Extra space after every character, in CSS pixels.
    pub letter_spacing: f32,
    /// Height of one line.
    pub line_height: TextLineHeight,
    /// `word-break`: where inside words a line may break.
    pub word_break: WordBreak,
    /// `overflow-wrap` (and its alias `word-wrap`): whether a word that does not fit a line
    /// on its own may be broken.
    pub overflow_wrap: OverflowWrap,
}

/// CSS `word-break`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum WordBreak {
    /// Lines break at the places the script allows: spaces, hyphens, and between CJK
    /// characters.
    #[default]
    Normal,
    /// Lines may break between any two characters.
    BreakAll,
    /// Lines do not break between CJK characters; spaces break as they do in `Normal`.
    KeepAll,
}

/// CSS `overflow-wrap`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum OverflowWrap {
    /// A word that is too long for its line overflows it.
    #[default]
    Normal,
    /// A word that is too long for a line of its own is broken between characters, and
    /// those break points count when the min-content width is worked out, so the box may
    /// shrink to one character.
    Anywhere,
    /// Like `Anywhere`, but the break points are left out of the min-content width, so the
    /// box does not shrink below its longest word.
    BreakWord,
}

impl TextStyle {
    /// The family list as a CSS `font-family` value, names with spaces quoted.
    pub fn font_family_css(&self) -> String {
        font_family_css(&self.font_family)
    }
}

fn font_family_css(families: &[String]) -> String {
    let mut out = String::new();
    for (index, family) in families.iter().enumerate() {
        if index > 0 {
            out.push_str(", ");
        }
        if is_generic_family(family) || !family.contains(char::is_whitespace) {
            out.push_str(family);
        } else {
            out.push('"');
            out.push_str(&family.replace('"', "\\\""));
            out.push('"');
        }
    }
    out
}

fn is_generic_family(name: &str) -> bool {
    matches!(
        name,
        "serif" | "sans-serif" | "monospace" | "cursive" | "fantasy" | "system-ui"
    )
}

/// `line-height`, resolved to pixels where CSS gives a length or a number.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TextLineHeight {
    /// `normal`: the font's own metrics decide.
    Normal,
    /// A fixed line height in CSS pixels.
    Px(f32),
}

/// How much horizontal room the text has.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum WidthConstraint {
    /// Break at every opportunity: the answer's width is the widest unbreakable piece.
    MinContent,
    /// Never wrap except at forced breaks.
    MaxContent,
    /// Wrap so no line is wider than this many CSS pixels.
    AtMost(f32),
}

impl WidthConstraint {
    /// The maximum line width, or `None` when lines may be as long as they like.
    /// `MinContent` has no fixed number; a measurer answers it by breaking everywhere.
    pub fn max_width(&self) -> Option<f32> {
        match self {
            WidthConstraint::AtMost(width) => Some(*width),
            WidthConstraint::MinContent | WidthConstraint::MaxContent => None,
        }
    }
}

/// `white-space-collapse`: what happens to spaces, tabs and newlines in the source.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WhiteSpaceCollapse {
    /// Runs of white space collapse to one space (`white-space: normal` and `nowrap`).
    Collapse,
    /// Spaces, tabs and newlines are kept (`white-space: pre` and `pre-wrap`).
    Preserve,
    /// Spaces collapse and newlines stay as forced breaks (`white-space: pre-line`).
    PreserveBreaks,
    /// Like `Preserve`, and spaces at the end of a line take room and may break
    /// (`white-space: break-spaces`).
    BreakSpaces,
}

/// CSS `white-space`, as the two longhands it sets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TextWhiteSpace {
    pub collapse: WhiteSpaceCollapse,
    /// `text-wrap-mode`. `false` (`white-space: nowrap` and `pre`) means lines break only at
    /// forced breaks, whatever room there is.
    pub wrap: bool,
}

impl TextWhiteSpace {
    /// `white-space: normal`.
    pub const NORMAL: Self = Self {
        collapse: WhiteSpaceCollapse::Collapse,
        wrap: true,
    };
    /// `white-space: nowrap`.
    pub const NOWRAP: Self = Self {
        collapse: WhiteSpaceCollapse::Collapse,
        wrap: false,
    };
    /// `white-space: pre`.
    pub const PRE: Self = Self {
        collapse: WhiteSpaceCollapse::Preserve,
        wrap: false,
    };
}

impl Default for TextWhiteSpace {
    fn default() -> Self {
        Self::NORMAL
    }
}

/// One question to a [`TextMeasurer`].
#[derive(Clone, Copy, Debug)]
pub struct TextMeasureRequest<'a> {
    /// The text as it is drawn: CSS white space already collapsed and `text-transform`
    /// already applied, so `Explorer` under `text-transform: uppercase` arrives as
    /// `EXPLORER`. A `\n` is a forced line break.
    pub text: &'a str,
    pub style: &'a TextStyle,
    /// How much room the lines have. Text that may not wrap ([`TextWhiteSpace::wrap`] is
    /// `false`) is always asked about with [`WidthConstraint::MaxContent`].
    pub width: WidthConstraint,
    /// How the text treats white space, and whether it may wrap.
    pub white_space: TextWhiteSpace,
}

/// A stretch of one inline formatting context's text that differs from the rest of it in
/// style or interactive ownership (such as a link or an inline element with an event
/// listener).
///
/// The range counts bytes of the text the request carries (after white space collapsing and
/// `text-transform`), so it indexes the same string the renderer measures and draws.
#[derive(Clone, Debug, PartialEq)]
pub struct SpanRun {
    pub start: usize,
    pub end: usize,
    /// Bolder than the text around it.
    pub bold: bool,
    /// Slanted where the text around it is not.
    pub italic: bool,
    pub underline: bool,
    pub line_through: bool,
    /// The run's colour when it is not the text's.
    pub color: Option<Rgba>,
    /// The run's `font-family` list when it is not the text's.
    pub font_family: Option<Vec<String>>,
    /// The run's font size in CSS pixels when it differs from the text's.
    pub font_size: Option<f32>,
    /// The run's numeric font weight (1 to 1000) when it differs from the text's.
    pub font_weight: Option<f32>,
    /// The run's letter spacing in CSS pixels when it differs from the text's.
    pub letter_spacing: Option<f32>,
    /// The run's line height when it differs from the text's.
    pub line_height: Option<TextLineHeight>,
    /// The inline element that owns this run when it differs from the text's owner
    /// (for example a link or an inline element with an event handler).
    pub owner: Option<NodeId>,
}

impl SpanRun {
    /// Whether `other` says the same about its letters and ownership, wherever it sits.
    pub(crate) fn same_look(&self, other: &SpanRun) -> bool {
        self.bold == other.bold
            && self.italic == other.italic
            && self.underline == other.underline
            && self.line_through == other.line_through
            && self.color == other.color
            && self.font_family == other.font_family
            && self.font_size == other.font_size
            && self.font_weight == other.font_weight
            && self.letter_spacing == other.letter_spacing
            && self.line_height == other.line_height
            && self.owner == other.owner
    }
}

/// A [`TextMeasurer`]'s answer, in CSS pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TextMetrics {
    /// Width of the widest line, trailing white space excluded.
    pub width: f32,
    /// Height of all lines together.
    pub height: f32,
    /// Distance from the top of the first line to its baseline.
    pub first_baseline: f32,
    /// How many lines the text took.
    pub line_count: u32,
}

/// Measures runs of text for the layout pass.
///
/// Called during layout, possibly several times for the same text under different width
/// constraints (a flex item is asked for its min-content and max-content widths before it
/// is given its final one). The answer must depend only on the request.
pub trait TextMeasurer {
    fn measure(&mut self, request: &TextMeasureRequest<'_>) -> TextMetrics;

    /// Like [`measure`](TextMeasurer::measure) for text whose runs differ in weight, slant,
    /// lines, colour or font family: a paragraph with a bold phrase in it. A measurer that
    /// can size such runs does; the default ignores them and answers for the text as one
    /// style, which is what a measurer that shapes with a single font can do.
    fn measure_spans(&mut self, request: &TextMeasureRequest<'_>, runs: &[SpanRun]) -> TextMetrics {
        let _ = runs;
        self.measure(request)
    }

    /// Called when a layout pass is over. A measurer that cannot answer a question while
    /// the pass runs (it answers with an estimate and keeps the question) resolves what it
    /// kept here, all at once, and returns `true` when its answers changed, so the layout
    /// runs again with them. The default has nothing to resolve.
    fn settle(&mut self) -> bool {
        false
    }

    /// Whether an answer given since the last [`settle`](TextMeasurer::settle) was an
    /// estimate that `settle` could not resolve yet: a renderer that has not composed its
    /// first frame has nothing to measure with. A layout that used such an answer is laid
    /// out again, from scratch, on the next frame, so no box keeps an estimate once the
    /// real answer can be had. The default never estimates.
    fn unsettled(&self) -> bool {
        false
    }

    /// Called when what the measurer's answers depend on changed (the theme, the design
    /// system), so answers it kept are stale. The default keeps nothing.
    fn invalidate(&mut self) {}

    /// Called when the page is zoomed by `zoom`: the factor the page is drawn at, so the
    /// text has to be measured at the same one. A measurer that keeps answers drops the
    /// ones made at another zoom. The default has no zoom to apply.
    fn set_zoom(&mut self, zoom: f32) {
        let _ = zoom;
    }
}

impl<F> TextMeasurer for F
where
    F: FnMut(&TextMeasureRequest<'_>) -> TextMetrics,
{
    fn measure(&mut self, request: &TextMeasureRequest<'_>) -> TextMetrics {
        self(request)
    }
}

/// Measures text with Parley.
///
/// This is the shaper blitz-dom uses. It does not apply a font's optical size axis, so for a
/// variable system font such as SF it answers narrower than Chromium or Compose would; a
/// measurer backed by the renderer replaces it where that matters.
pub struct ParleyMeasurer {
    font_ctx: FontContext,
    layout_ctx: LayoutContext<()>,
}

impl ParleyMeasurer {
    /// A measurer over the system's fonts.
    pub fn new() -> Self {
        Self::with_font_context(FontContext::default())
    }

    /// A measurer over the fonts already registered in `font_ctx`.
    pub fn with_font_context(font_ctx: FontContext) -> Self {
        Self {
            font_ctx,
            layout_ctx: LayoutContext::new(),
        }
    }
}

impl Default for ParleyMeasurer {
    fn default() -> Self {
        Self::new()
    }
}

impl TextMeasurer for ParleyMeasurer {
    fn measure(&mut self, request: &TextMeasureRequest<'_>) -> TextMetrics {
        self.measure_spans(request, &[])
    }

    fn measure_spans(&mut self, request: &TextMeasureRequest<'_>, runs: &[SpanRun]) -> TextMetrics {
        let style = request.style;
        let family = style.font_family_css();
        let mut builder =
            self.layout_ctx
                .ranged_builder(&mut self.font_ctx, request.text, 1.0, true);
        builder.push_default(StyleProperty::FontFamily(FontFamily::Source(Cow::Owned(
            family,
        ))));
        builder.push_default(StyleProperty::FontSize(style.font_size));
        builder.push_default(StyleProperty::FontWeight(FontWeight::new(
            style.font_weight,
        )));
        builder.push_default(StyleProperty::FontStyle(if style.italic {
            FontStyle::Italic
        } else {
            FontStyle::Normal
        }));
        builder.push_default(StyleProperty::LetterSpacing(style.letter_spacing));
        builder.push_default(StyleProperty::WordBreak(match style.word_break {
            WordBreak::Normal => ParleyWordBreak::Normal,
            WordBreak::BreakAll => ParleyWordBreak::BreakAll,
            WordBreak::KeepAll => ParleyWordBreak::KeepAll,
        }));
        builder.push_default(StyleProperty::OverflowWrap(match style.overflow_wrap {
            OverflowWrap::Normal => ParleyOverflowWrap::Normal,
            OverflowWrap::Anywhere => ParleyOverflowWrap::Anywhere,
            OverflowWrap::BreakWord => ParleyOverflowWrap::BreakWord,
        }));
        builder.push_default(StyleProperty::LineHeight(match style.line_height {
            // The same reading of `normal` blitz-dom applies, so the default measurer and
            // blitz-dom's own text agree.
            TextLineHeight::Normal => LineHeight::FontSizeRelative(1.2),
            TextLineHeight::Px(px) => LineHeight::Absolute(px),
        }));
        for run in runs {
            if run.start >= run.end || run.end > request.text.len() {
                continue;
            }
            let range = run.start..run.end;
            if let Some(families) = &run.font_family {
                builder.push(
                    StyleProperty::FontFamily(FontFamily::Source(Cow::Owned(font_family_css(
                        families,
                    )))),
                    range.clone(),
                );
            }
            if let Some(size) = run.font_size {
                builder.push(StyleProperty::FontSize(size), range.clone());
            }
            if let Some(weight) = run.font_weight {
                builder.push(
                    StyleProperty::FontWeight(FontWeight::new(weight)),
                    range.clone(),
                );
            } else if run.bold {
                builder.push(
                    StyleProperty::FontWeight(FontWeight::new(700.0)),
                    range.clone(),
                );
            }
            if run.italic {
                builder.push(StyleProperty::FontStyle(FontStyle::Italic), range.clone());
            }
            if let Some(spacing) = run.letter_spacing {
                builder.push(StyleProperty::LetterSpacing(spacing), range.clone());
            }
            if let Some(line_height) = run.line_height {
                builder.push(
                    StyleProperty::LineHeight(match line_height {
                        TextLineHeight::Normal => LineHeight::FontSizeRelative(1.2),
                        TextLineHeight::Px(px) => LineHeight::Absolute(px),
                    }),
                    range,
                );
            }
        }
        let mut layout: Layout<()> = builder.build(request.text);

        let max_advance = match request.width {
            // Text that may not wrap breaks only where it has a forced break.
            _ if !request.white_space.wrap => None,
            WidthConstraint::MinContent => Some(layout.calculate_content_widths().min),
            WidthConstraint::MaxContent => None,
            WidthConstraint::AtMost(width) => Some(width),
        };
        layout.break_all_lines(max_advance);

        let mut metrics = TextMetrics {
            height: layout.height(),
            ..TextMetrics::default()
        };
        for line in layout.lines() {
            let line_metrics = line.metrics();
            if metrics.line_count == 0 {
                metrics.first_baseline = line_metrics.baseline;
            }
            metrics.line_count += 1;
            metrics.width = metrics
                .width
                .max(line_metrics.advance - line_metrics.hanging_advance);
        }
        metrics
    }
}
