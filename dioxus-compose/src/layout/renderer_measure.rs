//! Text measured by the renderer, through the measure call.
//!
//! The renderer draws the text, so it is the one that knows how wide the text is: its
//! fonts, its optical sizes and its line breaking decide where every letter lands. A
//! layout that sized the same text with another shaper would leave gaps and overlaps
//! between the box and the glyphs in it.
//!
//! The layout pass asks for text sizes one run at a time and in the middle of Taffy's own
//! work, which is no place for a boundary crossing per run. So [`RendererMeasurer`] answers
//! from what it already knows, and for a run it does not know it answers with Parley and
//! writes the question down. When the pass is over, [`TextMeasurer::settle`] sends every
//! question written down in one call and keeps the answers, and the page is laid out again
//! with them. The second pass finds its answers in the cache, so a page costs one call, and
//! one more only when the first answers moved a width enough to ask something new.
//!
//! Without a renderer to answer (a call made outside the Host, a renderer that has not
//! composed its first frame, a build with no renderer) the Parley answers stand, and
//! nothing is asked again until the next pass.

use std::collections::HashMap;

use compose_rust::fonts::{FontRef, FontRefs};
use compose_rust::measure::{
    MEASURE_UNAVAILABLE, MeasureError, MeasureRequests, MeasureResult, MeasureStatus,
    TextConstraint, TextStyle as WireStyle, measurer,
};
use compose_rust::protocol::ProtocolError;
use compose_rust::schema::{GenericFamily, TypeRole};
use compose_rust::schema::{OverflowWrap as WireOverflowWrap, WordBreak as WireWordBreak};
use compose_rust::spans::{TextSpan, TextSpans};

use super::font_face::DeclaredFonts;
use super::measure::{
    OverflowWrap, ParleyMeasurer, SpanRun, TextLineHeight, TextMeasureRequest, TextMeasurer,
    TextMetrics, TextStyle, TextWhiteSpace, WidthConstraint, WordBreak,
};
use crate::paint::display_list::Rgba;

/// What the whole text says about its letters, which a run inherits and a gap between runs
/// is drawn with.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct SpanBase {
    pub italic: bool,
    pub underline: bool,
    pub line_through: bool,
    /// The text's numeric font weight, which picks the `@font-face` of a run that names a
    /// family without a weight of its own. `0` reads as 400.
    pub weight: f32,
}

/// The CSS font family list as compose-rust's font candidates, in the order CSS tries them.
/// `cursive` and `fantasy` have no counterpart there and are left out, so the next
/// candidate in the list is the one tried.
///
/// A family the document declares with `@font-face` is the asset of the face CSS font
/// matching picks for `weight` and `italic`, in the place the family holds, rather than a
/// system family of that name.
pub(crate) fn font_refs(
    family: &[String],
    weight: f32,
    italic: bool,
    fonts: &DeclaredFonts,
) -> FontRefs {
    let mut refs = Vec::with_capacity(family.len());
    for name in family {
        match name.as_str() {
            "system-ui" => refs.push(FontRef::Generic(GenericFamily::SystemUi)),
            "sans-serif" => refs.push(FontRef::Generic(GenericFamily::SansSerif)),
            "serif" => refs.push(FontRef::Generic(GenericFamily::Serif)),
            "monospace" => refs.push(FontRef::Generic(GenericFamily::Monospace)),
            "cursive" | "fantasy" => {}
            other => refs.push(match fonts.face(other, weight, italic) {
                Some(id) => FontRef::Asset(id),
                None => FontRef::System(other.to_string()),
            }),
        }
    }
    FontRefs::new(refs)
}

/// The spans compose-rust takes for `runs` laid over a text of `len` bytes.
///
/// The text is drawn and measured with the very same list, so what the renderer measures is
/// what it draws. A run says only what differs from the text, and a stretch between runs is
/// left out unless the whole text is slanted or has a line through it, which a text style
/// cannot say and a span can; then the stretch carries that. `colour` turns a run's colour
/// into the paint it travels as; the measure request passes one that leaves colours out,
/// because a colour does not change a size.
pub(crate) fn wire_spans(
    len: usize,
    base: SpanBase,
    runs: &[SpanRun],
    fonts: &DeclaredFonts,
    colour: &mut dyn FnMut(Rgba) -> Option<compose_rust::schema::Paint>,
    on_click: &mut dyn FnMut(&SpanRun) -> Option<u64>,
) -> TextSpans {
    let lined = base.italic || base.underline || base.line_through;
    let mut spans: Vec<(TextSpan, FontRefs)> = Vec::new();
    let gap = |from: usize, to: usize, spans: &mut Vec<(TextSpan, FontRefs)>| {
        if lined && to > from {
            let mut span = TextSpan::new(from as u32, (to - from) as u32);
            span.italic = base.italic;
            span.underline = base.underline;
            span.strikethrough = base.line_through;
            spans.push((span, FontRefs::default()));
        }
    };
    let mut at = 0;
    for run in runs {
        gap(at, run.start, &mut spans);
        let mut span = TextSpan::new(run.start as u32, (run.end - run.start) as u32);
        span.bold = run.bold;
        span.italic = base.italic || run.italic;
        span.underline = base.underline || run.underline;
        span.strikethrough = base.line_through || run.line_through;
        span.color = run.color.and_then(&mut *colour);
        span.on_click = on_click(run);
        let weight = run
            .font_weight
            .unwrap_or(if run.bold { 700.0 } else { base.weight });
        let run_fonts = run
            .font_family
            .as_deref()
            .map(|family| font_refs(family, weight, span.italic, fonts))
            .unwrap_or_default();
        spans.push((span, run_fonts));
        at = run.end;
    }
    gap(at, len, &mut spans);
    TextSpans::new_with_fonts(spans)
}

/// How many answers are kept before the cache starts over. A page asks for a few hundred.
const CACHE_LIMIT: usize = 20_000;

/// Everything the renderer's answer depends on, font family candidates included.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Key {
    text: String,
    font: Vec<u8>,
    font_size: u32,
    font_weight: u32,
    italic: bool,
    letter_spacing: u32,
    /// `None` is `line-height: normal`.
    line_height: Option<u32>,
    word_break: u8,
    overflow_wrap: u8,
    /// 0 min-content, 1 max-content, 2 at most `width`.
    constraint: u8,
    width: u32,
    wrap: bool,
    collapse: u8,
    /// The encoded runs and their font table; both empty for text in one style.
    spans: Vec<u8>,
    span_fonts: Vec<u8>,
    /// The bits of the zoom the answer was measured at.
    zoom: u32,
}

impl Key {
    fn of(
        request: &TextMeasureRequest<'_>,
        spans: &TextSpans,
        zoom: f32,
        fonts: &DeclaredFonts,
    ) -> Self {
        let style = request.style;
        let (constraint, width) = match request.width {
            WidthConstraint::MinContent => (0, 0.0),
            WidthConstraint::MaxContent => (1, 0.0),
            WidthConstraint::AtMost(width) => (2, width),
        };
        Self {
            text: request.text.to_owned(),
            font: font_refs(&style.font_family, style.font_weight, style.italic, fonts)
                .as_bytes()
                .to_vec(),
            font_size: style.font_size.to_bits(),
            font_weight: style.font_weight.to_bits(),
            italic: style.italic,
            letter_spacing: style.letter_spacing.to_bits(),
            line_height: match style.line_height {
                TextLineHeight::Normal => None,
                TextLineHeight::Px(px) => Some(px.to_bits()),
            },
            word_break: style.word_break as u8,
            overflow_wrap: style.overflow_wrap as u8,
            constraint,
            width: width.to_bits(),
            wrap: request.white_space.wrap,
            collapse: request.white_space.collapse as u8,
            spans: spans.as_bytes().to_vec(),
            span_fonts: spans.font_table().to_vec(),
            zoom: zoom.to_bits(),
        }
    }
}

/// A question written down during a pass, owned so it outlives the pass.
struct Question {
    key: Key,
    spans: TextSpans,
    style: TextStyle,
    width: WidthConstraint,
    white_space: TextWhiteSpace,
    /// The faces the document being laid out declared when the question was asked.
    fonts: DeclaredFonts,
}

/// A [`TextMeasurer`] that asks the renderer, with Parley standing in for what the
/// renderer has not answered.
pub struct RendererMeasurer {
    fallback: ParleyMeasurer,
    answers: HashMap<Key, TextMetrics>,
    asked: Vec<Question>,
    requests: MeasureRequests,
    results: Vec<MeasureResult>,
    calls: usize,
    /// The factor the page is drawn at, which the renderer measures at as well.
    zoom: f32,
}

impl RendererMeasurer {
    pub fn new() -> Self {
        Self::with_fallback(ParleyMeasurer::new())
    }

    /// A measurer whose stand-in answers come from `fallback`, which carries the fonts
    /// the page registered.
    pub fn with_fallback(fallback: ParleyMeasurer) -> Self {
        Self {
            fallback,
            answers: HashMap::new(),
            asked: Vec::new(),
            requests: MeasureRequests::new(),
            results: Vec::new(),
            calls: 0,
            zoom: 1.0,
        }
    }

    /// How many measure calls this measurer has made.
    pub fn calls(&self) -> usize {
        self.calls
    }

    /// The zoom the text is measured at.
    pub fn zoom(&self) -> f32 {
        self.zoom
    }

    /// Forgets every answer, for when what the renderer measures with changed.
    pub fn clear(&mut self) {
        self.answers.clear();
        self.asked.clear();
    }
}

impl Default for RendererMeasurer {
    fn default() -> Self {
        Self::new()
    }
}

/// The style the renderer measures with: the properties the page sends when it draws the
/// run, in the same units, so the measured size is the drawn size.
fn wire_style(style: &TextStyle, white_space: TextWhiteSpace, fonts: &DeclaredFonts) -> WireStyle {
    WireStyle {
        // Text from a page has no rung of the type ladder, and only text with none is
        // measured in its own fonts rather than the theme's.
        type_role: TypeRole::None,
        font: font_refs(&style.font_family, style.font_weight, style.italic, fonts),
        font_size: Some(style.font_size),
        font_weight: Some(style.font_weight.round().clamp(1.0, 1000.0) as u16),
        // The page draws a slant as a span over the text, never in the text style, and the
        // renderer tracks a slanted style differently from a slanted span. The slant goes
        // in the spans here as well (`measure_spans`), so the width measured is the width
        // drawn.
        italic: false,
        letter_spacing: Some(style.letter_spacing),
        // `normal` is the multiple the page draws it with.
        line_height: Some(match style.line_height {
            TextLineHeight::Px(px) => px,
            TextLineHeight::Normal => style.font_size * 1.2,
        }),
        wrap: white_space.wrap,
        word_break: Some(wire_word_break(style.word_break)),
        overflow_wrap: Some(wire_overflow_wrap(style.overflow_wrap)),
        // The page's sizes are CSS pixels, which the system's font scale does not enlarge.
        // The page's zoom travels beside the style: `settle` sets it on the requests before
        // the questions are added, the cache key holds it, and a change of zoom clears the
        // answers.
        absolute_size: true,
        ..WireStyle::default()
    }
}

impl TextMeasurer for RendererMeasurer {
    fn measure(&mut self, request: &TextMeasureRequest<'_>) -> TextMetrics {
        self.measure_spans(request, &[])
    }

    fn measure_spans(&mut self, request: &TextMeasureRequest<'_>, runs: &[SpanRun]) -> TextMetrics {
        // Only what changes a size goes in the question: a colour does not.
        // A text with no runs that is slanted all through is drawn as one italic span over
        // every byte, and `wire_spans` gives exactly that span for no runs and a slanted base.
        // The faces of the document whose layout pass is asking: each document lays out with
        // its own, so two pages on one screen measure in their own faces.
        let fonts = super::font_face::in_layout();
        let spans = if runs.is_empty() && !request.style.italic {
            TextSpans::default()
        } else {
            let base = SpanBase {
                italic: request.style.italic,
                weight: request.style.font_weight,
                ..SpanBase::default()
            };
            wire_spans(
                request.text.len(),
                base,
                runs,
                &fonts,
                &mut |_| None,
                &mut |_| None,
            )
        };
        let key = Key::of(request, &spans, self.zoom, &fonts);
        if let Some(metrics) = self.answers.get(&key) {
            return *metrics;
        }
        let provisional = self.fallback.measure_spans(request, runs);
        if !self.asked.iter().any(|question| question.key == key) {
            self.asked.push(Question {
                key,
                spans,
                style: request.style.clone(),
                width: request.width,
                white_space: request.white_space,
                fonts,
            });
        }
        provisional
    }

    fn invalidate(&mut self) {
        self.clear();
    }

    fn unsettled(&self) -> bool {
        !self.asked.is_empty()
    }

    fn set_zoom(&mut self, zoom: f32) {
        let zoom = if zoom.is_finite() && zoom > 0.0 {
            zoom
        } else {
            1.0
        };
        if zoom.to_bits() != self.zoom.to_bits() {
            self.zoom = zoom;
            self.clear();
        }
    }

    fn settle(&mut self) -> bool {
        if self.asked.is_empty() {
            return false;
        }
        let questions = std::mem::take(&mut self.asked);
        // Outside a Host call there is no renderer standing still to answer.
        let Ok(mut asker) = measurer() else {
            return false;
        };
        self.requests.clear();
        self.requests.set_zoom(self.zoom);
        for question in &questions {
            let constraint = match question.width {
                WidthConstraint::MinContent => TextConstraint::MinContent,
                WidthConstraint::MaxContent => TextConstraint::MaxContent,
                WidthConstraint::AtMost(width) => TextConstraint::AtMost(width),
            };
            self.requests.text(
                &question.key.text,
                &question.spans,
                &wire_style(&question.style, question.white_space, &question.fonts),
                constraint,
            );
        }
        let asked = {
            frame_measure_call!(questions.len());
            let _wait = frame_phase!(MeasureWait);
            asker.measure(&mut self.requests, &mut self.results)
        };
        match asked {
            Ok(()) => {}
            // The renderer has not composed its first frame, so it has nothing to measure
            // with yet. The questions are kept: the layout that used the stand-in answers
            // is laid out again, and asks again, until the renderer can answer them.
            Err(MeasureError::Refused(ProtocolError::MeasureRefused(MEASURE_UNAVAILABLE))) => {
                self.asked = questions;
                return false;
            }
            Err(_) => return false,
        }
        self.calls += 1;
        if self.answers.len() + questions.len() > CACHE_LIMIT {
            self.answers.clear();
        }
        let mut learned = false;
        for (question, result) in questions.into_iter().zip(self.results.iter()) {
            if result.status() != MeasureStatus::Ok {
                continue;
            }
            self.answers.insert(
                question.key,
                TextMetrics {
                    width: result.width,
                    height: result.height,
                    first_baseline: if result.first_baseline.is_nan() {
                        0.0
                    } else {
                        result.first_baseline
                    },
                    line_count: result.line_count,
                },
            );
            learned = true;
        }
        learned
    }
}

/// The wire value of a run's `word-break`.
pub(crate) fn wire_word_break(word_break: WordBreak) -> WireWordBreak {
    match word_break {
        WordBreak::Normal => WireWordBreak::Normal,
        WordBreak::BreakAll => WireWordBreak::BreakAll,
        WordBreak::KeepAll => WireWordBreak::KeepAll,
    }
}

/// The wire value of a run's `overflow-wrap`.
pub(crate) fn wire_overflow_wrap(overflow_wrap: OverflowWrap) -> WireOverflowWrap {
    match overflow_wrap {
        OverflowWrap::Normal => WireOverflowWrap::Normal,
        OverflowWrap::Anywhere => WireOverflowWrap::Anywhere,
        OverflowWrap::BreakWord => WireOverflowWrap::BreakWord,
    }
}
