//! Syntax colouring, done on a worker thread and delivered as colour roles.
//!
//! The highlighter is regular-expression based, so its cost grows with the number of
//! lines, and a block of a few thousand lines would spend the whole frame budget on its
//! own. It therefore never runs on the UI thread: a code block asks for its colours, shows
//! plain monospace until they arrive, and then changes one property, its runs.
//!
//! The highlighter's own colour themes are not used. Grammars name what each piece of
//! code is (`comment.line`, `string.quoted.double`, `entity.name.function`), and the table
//! below turns those names into the code colour roles, which the design system resolves.

use crate::code::CodeSpan;
use std::cell::Cell;

thread_local! {
    static RUNS_ON_THIS_THREAD: Cell<usize> = const { Cell::new(0) };
}

/// How many times the highlighter has run on the calling thread.
///
/// Exists so a test can show that drawing a code block never highlights on the thread
/// that draws.
#[doc(hidden)]
pub fn runs_on_this_thread() -> usize {
    RUNS_ON_THIS_THREAD.with(Cell::get)
}

/// The languages a fence may name, with the words that name them.
///
/// The first column is what a fence says, lower-cased; the second is what the grammar set
/// is searched by (an extension, then a name), and the third is the grammar's own name,
/// tried when the second finds nothing.
const LANGUAGES: &[(&[&str], &str, &str)] = &[
    (&["rust", "rs"], "rs", "Rust"),
    (&["kotlin", "kt", "kts"], "kt", "Kotlin"),
    (&["swift"], "swift", "Swift"),
    (&["java"], "java", "Java"),
    (&["c", "h"], "c", "C"),
    (
        &["c++", "cpp", "cc", "cxx", "hpp", "hh", "hxx"],
        "cpp",
        "C++",
    ),
    (&["c#", "csharp", "cs"], "cs", "C#"),
    (&["go", "golang"], "go", "Go"),
    (&["python", "py", "py3", "python3"], "py", "Python"),
    (
        &["javascript", "js", "mjs", "cjs", "node", "jsx"],
        "js",
        "JavaScript",
    ),
    (&["typescript", "ts", "mts", "cts"], "ts", "TypeScript"),
    (&["tsx"], "tsx", "TypeScriptReact"),
    (&["json", "jsonc"], "json", "JSON"),
    (&["yaml", "yml"], "yaml", "YAML"),
    (&["toml"], "toml", "TOML"),
    (&["html", "htm", "xhtml"], "html", "HTML"),
    (&["css"], "css", "CSS"),
    (
        &["shell", "sh", "bash", "zsh", "console", "shellscript"],
        "sh",
        "Bourne Again Shell (bash)",
    ),
    (&["sql"], "sql", "SQL"),
    (&["markdown", "md"], "md", "Markdown"),
    (&["dockerfile", "docker"], "Dockerfile", "Dockerfile"),
    (&["ruby", "rb"], "rb", "Ruby"),
];

/// The grammar a fence's language word stands for, as the lookup key the highlighter
/// uses. Common aliases resolve to the same key as the language's full name, so `rs` and
/// `rust` are coloured identically. A word not in the table is passed on as it is, and the
/// grammar set gets a chance to know it.
pub fn canonical_language(language: &str) -> String {
    let lowered = language.trim().to_ascii_lowercase();
    LANGUAGES
        .iter()
        .find(|(names, _, _)| names.contains(&lowered.as_str()))
        .map_or(lowered, |(_, key, _)| (*key).to_owned())
}

/// The fence words the crate promises to colour, one per language.
pub fn supported_languages() -> impl Iterator<Item = &'static str> {
    LANGUAGES.iter().map(|(names, _, _)| names[0])
}

pub(crate) mod engine {
    use super::{CodeSpan, LANGUAGES, RUNS_ON_THIS_THREAD};
    use dioxus_compose::ColorRole;
    use std::sync::OnceLock;
    use two_face::re_exports::syntect::parsing::{
        ParseState, Scope, ScopeStack, SyntaxReference, SyntaxSet,
    };

    static SET: OnceLock<SyntaxSet> = OnceLock::new();

    fn syntaxes() -> &'static SyntaxSet {
        SET.get_or_init(two_face::syntax::extra_newlines)
    }

    /// Whether the grammar set is in memory. Each language's grammar is decoded on its
    /// first line, separately (syntect keeps them serialized until then).
    #[cfg_attr(not(any(target_family = "wasm", test)), allow(dead_code))]
    pub(crate) fn is_loaded() -> bool {
        SET.get().is_some()
    }

    /// Loads the grammar set: every language's name and scopes, not its rules.
    #[cfg_attr(not(any(target_family = "wasm", test)), allow(dead_code))]
    pub(crate) fn load() {
        let _ = syntaxes();
    }

    /// Decodes `language`'s grammar by colouring one empty line with it.
    #[cfg_attr(not(any(target_family = "wasm", test)), allow(dead_code))]
    pub(crate) fn warm(language: &str) {
        if let Some(mut slices) = Slices::new(language, std::sync::Arc::from("\n")) {
            slices.step(usize::MAX);
        }
    }

    /// Grammar scope prefixes and the role each is drawn in. The innermost scope that has
    /// an entry decides, and within one scope the first matching entry does, so the more
    /// specific names come first.
    const SCOPES: &[(&str, ColorRole)] = &[
        ("punctuation.definition.comment", ColorRole::SyntaxComment),
        ("comment", ColorRole::SyntaxComment),
        ("constant.character.escape", ColorRole::SyntaxEscape),
        ("punctuation.definition.string", ColorRole::SyntaxString),
        ("string", ColorRole::SyntaxString),
        ("constant.numeric", ColorRole::SyntaxNumber),
        ("support.constant", ColorRole::SyntaxConstant),
        ("constant", ColorRole::SyntaxConstant),
        ("variable.language", ColorRole::SyntaxKeyword),
        ("keyword.operator", ColorRole::SyntaxOperator),
        ("keyword", ColorRole::SyntaxKeyword),
        ("storage.type.primitive", ColorRole::SyntaxType),
        ("storage.type.numeric", ColorRole::SyntaxType),
        ("storage", ColorRole::SyntaxKeyword),
        ("support.macro", ColorRole::SyntaxMacro),
        ("entity.name.macro", ColorRole::SyntaxMacro),
        ("entity.name.function.macro", ColorRole::SyntaxMacro),
        ("support.function.macro", ColorRole::SyntaxMacro),
        ("entity.name.function", ColorRole::SyntaxFunction),
        ("support.function", ColorRole::SyntaxFunction),
        ("variable.function", ColorRole::SyntaxFunction),
        ("entity.name.tag", ColorRole::SyntaxTag),
        ("entity.other.attribute-name", ColorRole::SyntaxAttribute),
        ("support.type.property-name", ColorRole::SyntaxProperty),
        ("entity.name.type", ColorRole::SyntaxType),
        ("entity.name.class", ColorRole::SyntaxType),
        ("entity.name.struct", ColorRole::SyntaxType),
        ("entity.name.enum", ColorRole::SyntaxType),
        ("entity.name.trait", ColorRole::SyntaxType),
        ("entity.name.interface", ColorRole::SyntaxType),
        ("entity.other.inherited-class", ColorRole::SyntaxType),
        ("support.type", ColorRole::SyntaxType),
        ("support.class", ColorRole::SyntaxType),
        ("variable.other.member", ColorRole::SyntaxProperty),
        ("variable.other.property", ColorRole::SyntaxProperty),
        ("meta.property-name", ColorRole::SyntaxProperty),
        ("variable.parameter", ColorRole::SyntaxVariable),
        ("variable", ColorRole::SyntaxVariable),
        ("markup.heading", ColorRole::SyntaxKeyword),
        ("markup.inserted", ColorRole::DiffAdded),
        ("markup.deleted", ColorRole::DiffRemoved),
        ("markup.changed", ColorRole::DiffModified),
        ("markup.raw", ColorRole::SyntaxString),
        ("markup.underline.link", ColorRole::SyntaxString),
        ("punctuation", ColorRole::SyntaxPunctuation),
    ];

    fn scope_table() -> &'static [(Scope, ColorRole)] {
        static TABLE: OnceLock<Vec<(Scope, ColorRole)>> = OnceLock::new();
        TABLE.get_or_init(|| {
            SCOPES
                .iter()
                .filter_map(|(name, role)| Scope::new(name).ok().map(|scope| (scope, *role)))
                .collect()
        })
    }

    fn role_of(stack: &ScopeStack, table: &[(Scope, ColorRole)]) -> Option<ColorRole> {
        stack.as_slice().iter().rev().find_map(|scope| {
            table
                .iter()
                .find(|(prefix, _)| prefix.is_prefix_of(*scope))
                .map(|(_, role)| *role)
        })
    }

    fn syntax_for(key: &str) -> Option<&'static SyntaxReference> {
        let set = syntaxes();
        set.find_syntax_by_token(key).or_else(|| {
            LANGUAGES
                .iter()
                .find(|(_, lookup, _)| *lookup == key)
                .and_then(|(_, _, name)| set.find_syntax_by_name(name))
        })
    }

    fn push(spans: &mut Vec<CodeSpan>, start: usize, end: usize, role: Option<ColorRole>) {
        let Some(role) = role else {
            return;
        };
        if end <= start {
            return;
        }
        if let Some(last) = spans.last_mut()
            && last.role == Some(role)
            && (last.start + last.len) as usize == start
        {
            last.len += (end - start) as u32;
            return;
        }
        spans.push(CodeSpan::colored(start as u32, (end - start) as u32, role));
    }

    /// A highlight that can stop at any line boundary and carry on later, so the browser
    /// build can colour a long block a slice at a time on the UI thread.
    pub(crate) struct Slices {
        text: std::sync::Arc<str>,
        state: ParseState,
        stack: ScopeStack,
        spans: Vec<CodeSpan>,
        offset: usize,
        coloured: usize,
        failed: bool,
    }

    impl Slices {
        /// `None` when no grammar knows `language`.
        pub(crate) fn new(language: &str, text: std::sync::Arc<str>) -> Option<Slices> {
            RUNS_ON_THIS_THREAD.with(|runs| runs.set(runs.get() + 1));
            let syntax = syntax_for(&super::canonical_language(language))?;
            Some(Slices {
                text,
                state: ParseState::new(syntax),
                stack: ScopeStack::new(),
                spans: Vec::new(),
                offset: 0,
                coloured: 0,
                failed: false,
            })
        }

        pub(crate) fn is_done(&self) -> bool {
            self.failed || self.offset >= self.text.len()
        }

        /// How many bytes the last `step` coloured. Lines left plain are not counted:
        /// skipping one costs nothing.
        #[cfg_attr(not(test), allow(dead_code))]
        pub(crate) fn coloured(&self) -> usize {
            self.coloured
        }

        /// Colours whole lines while they fit in `budget` bytes, or until the text ends.
        /// Always takes at least one line, so every call makes progress; a line longer
        /// than `budget` is then a slice of its own.
        pub(crate) fn step(&mut self, budget: usize) {
            let set = syntaxes();
            let table = scope_table();
            let text = self.text.clone();
            let start = self.offset;
            let stop = start.saturating_add(budget.max(1));
            self.coloured = 0;
            while !self.is_done() && self.offset < stop {
                let rest = &text[self.offset..];
                let line = match rest.find('\n') {
                    Some(at) => &rest[..=at],
                    None => rest,
                };
                if self.offset > start && self.offset + line.len() > stop {
                    break;
                }
                let offset = self.offset;
                self.offset += line.len();
                // One line cannot be cut, so a line past the limit stays plain and the
                // grammar carries on from the state before it.
                if line.len() > super::LINE_LIMIT {
                    continue;
                }
                let Ok(operations) = self.state.parse_line(line, set) else {
                    self.failed = true;
                    break;
                };
                self.coloured += line.len();
                let mut cursor = 0;
                for (at, operation) in operations {
                    let at = at.min(line.len());
                    if at > cursor {
                        push(
                            &mut self.spans,
                            offset + cursor,
                            offset + at,
                            role_of(&self.stack, table),
                        );
                        cursor = at;
                    }
                    if self.stack.apply(&operation).is_err() {
                        self.failed = true;
                        return;
                    }
                }
                // The line break itself is never coloured.
                let end = line.strip_suffix('\n').map_or(line.len(), str::len);
                if end > cursor {
                    push(
                        &mut self.spans,
                        offset + cursor,
                        offset + end,
                        role_of(&self.stack, table),
                    );
                }
            }
        }

        pub(crate) fn finish(self) -> Vec<CodeSpan> {
            self.spans
        }
    }

    pub(super) fn highlight(language: &str, text: &str) -> Option<Vec<CodeSpan>> {
        let mut slices = Slices::new(language, std::sync::Arc::from(text))?;
        while !slices.is_done() {
            slices.step(usize::MAX);
        }
        Some(slices.finish())
    }
}

/// Colours `text` as the language a fence named. `None` when no grammar knows the
/// language, which callers draw as plain monospace.
///
/// Runs on the calling thread. On targets with threads, the `Markdown` and `CodeBlock`
/// components hand the work to the highlighter thread rather than calling this on the UI
/// thread.
pub fn highlight(language: &str, text: &str) -> Option<Vec<CodeSpan>> {
    engine::highlight(language, text)
}

/// What a code block gets back: the key it asked with, and the runs.
pub(crate) type Delivery = Box<dyn FnOnce(u64, std::sync::Arc<Vec<CodeSpan>>) + Send>;

/// Results kept for blocks that come back, such as a message scrolled out of a list
/// and back in. Bounded, because a long session sees a great deal of code.
const CACHE_LIMIT: usize = 128;

#[cfg(not(target_family = "wasm"))]
mod worker {
    use super::{CACHE_LIMIT, CodeSpan, Delivery};
    use std::collections::HashMap;
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::sync::mpsc::{Sender, channel};
    use std::sync::{Arc, OnceLock};

    pub(super) struct Job {
        pub key: u64,
        pub language: String,
        pub text: Arc<str>,
        pub deliver: Delivery,
    }

    pub(super) fn sender() -> Option<&'static Sender<Job>> {
        static SENDER: OnceLock<Option<Sender<Job>>> = OnceLock::new();
        SENDER
            .get_or_init(|| {
                let (sender, receiver) = channel::<Job>();
                std::thread::Builder::new()
                    .name("dioxus-compose-markdown-highlight".to_owned())
                    .spawn(move || {
                        let mut cache: HashMap<u64, Arc<Vec<CodeSpan>>> = HashMap::new();
                        for job in receiver {
                            let spans = match cache.get(&job.key) {
                                Some(spans) => spans.clone(),
                                None => {
                                    // A grammar that trips the engine must not take the
                                    // thread down with it: every later block would stay
                                    // plain for the rest of the session.
                                    let result = catch_unwind(AssertUnwindSafe(|| {
                                        super::highlight(&job.language, &job.text)
                                            .unwrap_or_default()
                                    }));
                                    let spans = Arc::new(result.unwrap_or_default());
                                    if cache.len() >= CACHE_LIMIT {
                                        cache.clear();
                                    }
                                    cache.insert(job.key, spans.clone());
                                    spans
                                }
                            };
                            let deliver = job.deliver;
                            let _ = catch_unwind(AssertUnwindSafe(move || deliver(job.key, spans)));
                        }
                    })
                    .ok()
                    .map(|_| sender)
            })
            .as_ref()
    }
}

/// How many bytes of code one slice colours on a thread that also draws (the browser
/// build). Colouring runs at about 390 bytes a millisecond, and a 256 byte slice measured
/// 0.91 ms at worst, within the 1 ms streaming frame.
#[cfg(any(target_family = "wasm", test))]
pub(crate) const SLICE_BYTES: usize = 256;

/// A line longer than this is left plain. One line cannot be cut into slices, so in the
/// browser build, where colouring shares the thread that draws, a line longer than a
/// slice would overrun the frame; elsewhere a worker thread colours, and only a minified
/// one-line file is left plain.
#[cfg(target_family = "wasm")]
pub(crate) const LINE_LIMIT: usize = SLICE_BYTES;
#[cfg(not(target_family = "wasm"))]
pub(crate) const LINE_LIMIT: usize = 20_000;

// On the web a line longer than a slice is left plain, so no slice runs past SLICE_BYTES.
#[cfg(target_family = "wasm")]
const _: () = assert!(LINE_LIMIT <= SLICE_BYTES);

/// Grammars whose first decode measured under 1 ms (JSON 0.54 ms, Dockerfile 0.28 ms).
/// The browser build decodes these in a frame of their own after the block appears; every
/// other grammar takes longer than a frame and cannot be split, so it is decoded while the
/// first block in that language renders, before the frame that shows the block.
#[cfg(any(target_family = "wasm", test))]
const DECODED_IN_A_FRAME: &[&str] = &["json", "dockerfile"];

/// Wakes the browser build's highlight tasks that are waiting for a frame. The code block
/// and the document call it when they render; on other targets it does nothing.
pub(crate) fn resume() {
    #[cfg(any(target_family = "wasm", test))]
    inline::resume();
}

/// The browser build's highlighter: there is no worker thread, so it runs as a Dioxus task
/// on the UI thread, one unit of work per frame: loading the grammar set, decoding one
/// language's grammar, or colouring one slice. Compiled for tests as well, so the slicing
/// is checked on every platform.
#[cfg(any(target_family = "wasm", test))]
pub(crate) mod inline {
    use super::{CACHE_LIMIT, CodeSpan, Delivery, SLICE_BYTES, engine};
    use dioxus_compose::prelude::dioxus_core;
    use std::cell::RefCell;
    use std::collections::{HashMap, HashSet};
    use std::future::Future;
    use std::pin::Pin;
    use std::sync::Arc;
    use std::task::{Context, Poll, Waker};

    thread_local! {
        static CACHE: RefCell<HashMap<u64, Arc<Vec<CodeSpan>>>> = RefCell::new(HashMap::new());
        static WAITING: RefCell<Vec<Waker>> = const { RefCell::new(Vec::new()) };
        static WARM: RefCell<HashSet<String>> = RefCell::new(HashSet::new());
    }

    pub(crate) fn resume() {
        for waker in WAITING.with(|waiting| std::mem::take(&mut *waiting.borrow_mut())) {
            waker.wake();
        }
    }

    /// Pending until the component that owns the task renders again and calls `resume`.
    ///
    /// A task that only woke itself would be polled again inside the same
    /// `render_immediate`, before the frame. Parking the waker until the owner renders,
    /// and marking the owner dirty, puts each unit of work in a frame of its own: the
    /// owner's render wakes the task, and the scheduler polls it on the next frame.
    struct NextFrame(bool);

    impl Future for NextFrame {
        type Output = ();
        fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
            if self.0 {
                return Poll::Ready(());
            }
            self.0 = true;
            WAITING.with(|waiting| waiting.borrow_mut().push(cx.waker().clone()));
            Poll::Pending
        }
    }

    async fn next_frame(owner: &(dyn Fn() + Send + Sync)) {
        owner();
        NextFrame(false).await;
    }

    /// Whatever of the set and `language` is not loaded yet, a frame each.
    async fn load(language: &str, owner: &(dyn Fn() + Send + Sync)) {
        if !engine::is_loaded() {
            engine::load();
            next_frame(owner).await;
        }
        let canonical = super::canonical_language(language);
        if !WARM.with(|warm| warm.borrow().contains(canonical.as_str())) {
            engine::warm(language);
            WARM.with(|warm| warm.borrow_mut().insert(canonical));
            next_frame(owner).await;
        }
    }

    /// Whether `language`'s grammar has been decoded on this thread.
    #[cfg(test)]
    pub(crate) fn is_warm(language: &str) -> bool {
        WARM.with(|warm| {
            warm.borrow()
                .contains(super::canonical_language(language).as_str())
        })
    }

    /// Decodes `language`'s grammar now, in the render that shows its first block, if it
    /// takes longer than a frame: it cannot be split, and a frame of its own would be a
    /// visible stall. Applications that never show a block in that language never pay it.
    fn load_slow_now(language: &str) {
        let canonical = super::canonical_language(language);
        if super::DECODED_IN_A_FRAME.contains(&canonical.as_str())
            || WARM.with(|warm| warm.borrow().contains(canonical.as_str()))
        {
            return;
        }
        engine::load();
        engine::warm(language);
        WARM.with(|warm| warm.borrow_mut().insert(canonical));
    }

    /// Must be called while a component renders: the task belongs to that component, ends
    /// with it, and is resumed by its renders.
    pub(crate) fn run(key: u64, language: &str, text: Arc<str>, deliver: Delivery) {
        if let Some(spans) = CACHE.with(|cache| cache.borrow().get(&key).cloned()) {
            deliver(key, spans);
            return;
        }
        load_slow_now(language);
        let language = language.to_owned();
        let owner = dioxus_core::schedule_update();
        dioxus_core::spawn(async move {
            load(&language, &*owner).await;
            let Some(mut slices) = engine::Slices::new(&language, text) else {
                deliver(key, Arc::new(Vec::new()));
                return;
            };
            loop {
                slices.step(SLICE_BYTES);
                if slices.is_done() {
                    break;
                }
                next_frame(&*owner).await;
            }
            let spans = Arc::new(slices.finish());
            CACHE.with(|cache| {
                let mut cache = cache.borrow_mut();
                if cache.len() >= CACHE_LIMIT {
                    cache.clear();
                }
                cache.insert(key, spans.clone());
            });
            deliver(key, spans);
        });
    }
}

/// Asks the highlighter for `text`'s colours.
///
/// On targets with threads, `deliver` runs on the highlighter worker thread. On wasm,
/// where there is no worker thread, the pure-Rust engine runs inline with a bounded cache
/// and invokes `deliver` immediately.
pub(crate) fn request(key: u64, language: &str, text: std::sync::Arc<str>, deliver: Delivery) {
    #[cfg(not(target_family = "wasm"))]
    {
        if let Some(sender) = worker::sender() {
            let _ = sender.send(worker::Job {
                key,
                language: language.to_owned(),
                text,
                deliver,
            });
        }
    }
    #[cfg(target_family = "wasm")]
    {
        inline::run(key, language, text, deliver);
    }
}

/// The key a result is filed under: the language and the exact text.
pub(crate) fn key_of(language: &str, text: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    canonical_language(language).hash(&mut hasher);
    text.hash(&mut hasher);
    hasher.finish()
}

#[cfg(test)]
mod tests {
    use super::*;
    use dioxus_compose::prelude::dioxus_core;
    use std::sync::Arc;
    use std::sync::mpsc::channel;
    use std::time::Duration;

    #[test]
    fn fr37_highlight_api_produces_spans_and_canonicalizes_aliases() {
        let rust = highlight("rust", "fn main() { let x = 42; }\n")
            .expect("rust grammar should be available");
        assert!(
            !rust.is_empty(),
            "rust code should produce highlighted spans"
        );
        let rs = highlight("rs", "fn main() { let x = 42; }\n")
            .expect("rs alias should resolve to rust grammar");
        assert_eq!(rust, rs);
        assert_eq!(highlight("unknown-lang-xyz", "plain text\n"), None);
    }

    #[test]
    fn fr37_highlight_request_delivers_spans() {
        let code = "fn add(a: i32, b: i32) -> i32 { a + b }\n";
        let key = key_of("rust", code);
        let (tx, rx) = channel();
        request(
            key,
            "rust",
            Arc::<str>::from(code),
            Box::new(move |delivered_key, spans| {
                let _ = tx.send((delivered_key, spans));
            }),
        );
        let (delivered_key, spans) = rx
            .recv_timeout(Duration::from_secs(30))
            .expect("highlight delivery should arrive");
        assert_eq!(delivered_key, key);
        assert!(
            !spans.is_empty(),
            "delivered rust spans should not be empty"
        );
    }

    /// A Rust block of `lines` lines, plus one line of `long` bytes in the middle.
    fn big_block(lines: usize, long: usize) -> String {
        let mut code = String::new();
        for n in 0..lines {
            if n == lines / 2 && long > 0 {
                code.push_str("let s = \"");
                code.push_str(&"x".repeat(long));
                code.push_str("\";\n");
            }
            code.push_str(&format!(
                "    let value_{n} = compute({n}, \"text {n}\") + 0x{n:x}; // note {n}\n"
            ));
        }
        code
    }

    // On the web the highlighter runs on the UI thread, a slice at a time, and no slice
    // colours more than SLICE_BYTES. The bound is in bytes, not milliseconds, because a
    // test runner's clock measures the runner: colouring costs about 390 bytes a
    // millisecond in a release build (a 256 byte slice 0.86 ms at worst on the machine
    // these numbers were recorded on), and a shared CI machine ran it in 1.28 ms at best.
    // `fr37_21_measured_web_slice_stays_within_the_streaming_frame` (feature `measure`)
    // measures the times on this machine and holds them to the frame.
    #[test]
    fn fr37_21_every_web_slice_stays_within_the_streaming_frame() {
        let mut varied = String::new();
        for n in 0..2000 {
            varied.push_str(&format!("let v{n} = \"{}\";\n", "x".repeat(n % 240)));
        }
        let mut slices_seen = 0;
        for code in [big_block(5000, 0), big_block(5000, 50_000), varied] {
            let mut slices = engine::Slices::new("rust", Arc::from(code.as_str())).expect("rust");
            while !slices.is_done() {
                slices.step(SLICE_BYTES);
                slices_seen += 1;
                assert!(
                    slices.coloured() <= SLICE_BYTES,
                    "slice {slices_seen} coloured {} bytes, more than {SLICE_BYTES}",
                    slices.coloured()
                );
            }
        }
    }

    // Slices joined give what one pass gives, and a line past the limit
    // is left plain on every platform.
    #[test]
    fn fr37_21_slices_join_to_the_whole_and_long_lines_stay_plain() {
        let code = big_block(400, LINE_LIMIT + 1);
        let whole = highlight("rust", &code).expect("rust");
        let mut slices = engine::Slices::new("rust", Arc::from(code.as_str())).expect("rust");
        let mut steps = 0;
        while !slices.is_done() {
            slices.step(SLICE_BYTES);
            steps += 1;
        }
        assert!(
            steps > code.len() / SLICE_BYTES / 2,
            "{steps} slices for {} bytes",
            code.len()
        );
        assert_eq!(slices.finish(), whole);
        let long_at = code.find("let s = ").expect("the long line") as u32;
        let long_end = long_at + LINE_LIMIT as u32 + 12;
        assert!(
            whole
                .iter()
                .all(|span| span.start + span.len <= long_at || span.start >= long_end),
            "nothing on the long line is coloured"
        );
        assert!(
            whole.iter().any(|span| span.start >= long_end),
            "the lines after it still are"
        );
    }

    // In a Dioxus tree, the web highlighter hands the frame back after
    // every slice (wait_for_work returns with the block dirty) and delivers once, at the end.
    #[test]
    fn fr37_21_the_web_highlighter_returns_to_the_frame_between_slices() {
        use dioxus_core::{Element, VirtualDom};
        use std::cell::RefCell;
        use std::task::{Context, Poll, Waker};

        thread_local! {
            static GOT: RefCell<Vec<(u64, usize)>> = const { RefCell::new(Vec::new()) };
        }
        fn code() -> String {
            big_block(300, 0)
        }
        fn app() -> Element {
            resume();
            dioxus_core::use_hook(|| {
                let code = code();
                let key = key_of("rust", &code);
                inline::run(
                    key,
                    "rust",
                    Arc::from(code.as_str()),
                    Box::new(|key, spans| {
                        GOT.with(|g| g.borrow_mut().push((key, spans.len())));
                    }),
                );
            });
            Ok(dioxus_core::VNode::placeholder())
        }

        let mut dom = VirtualDom::new(app);
        dom.rebuild_in_place();
        let code = code();
        let expected = highlight("rust", &code).expect("rust").len();
        let mut cx = Context::from_waker(Waker::noop());
        let mut frames = 0;
        loop {
            let ready = {
                let mut work = std::pin::pin!(dom.wait_for_work());
                work.as_mut().poll(&mut cx)
            };
            if !GOT.with(|g| g.borrow().is_empty()) {
                break;
            }
            assert_eq!(
                ready,
                Poll::Ready(()),
                "a slice hands the frame back (after {frames} frames)"
            );
            dom.render_immediate_to_vec();
            frames += 1;
            assert!(frames < 10_000, "the highlight never finished");
        }
        let got = GOT.with(|g| g.borrow().clone());
        assert_eq!(
            got,
            vec![(key_of("rust", &code), expected)],
            "delivered once, with every span"
        );
        assert!(
            // A slice ends on the first line boundary at or past SLICE_BYTES, so it can
            // run one line over; every line here is under SLICE_BYTES.
            frames >= code.len() / (2 * SLICE_BYTES),
            "{frames} frames for {} bytes",
            code.len()
        );
    }

    // A grammar that takes longer than a frame loads while its block's
    // first render runs; after that, no frame of the web highlighter (a grammar that fits a
    // frame included, and colouring blocks in two languages) runs past the 1 ms streaming
    // frame. Retried, as the other timing checks are.
    #[test]
    fn fr37_21_no_frame_after_first_paint_runs_past_the_streaming_frame() {
        use dioxus_core::{Element, VirtualDom};
        use std::task::{Context, Poll, Waker};

        fn app() -> Element {
            resume();
            dioxus_core::use_hook(|| {
                for (language, code) in [
                    ("json", "{\"a\": [1, 2, \"three\"]}\n".repeat(200)),
                    (
                        "typescript",
                        "const value: number = compute(1, \"a\"); // x\n".repeat(200),
                    ),
                    ("rust", big_block(200, 0)),
                ] {
                    inline::run(
                        key_of(language, &code),
                        language,
                        Arc::from(code.as_str()),
                        Box::new(|_, _| {}),
                    );
                }
            });
            Ok(dioxus_core::VNode::placeholder())
        }

        let budget = Duration::from_millis(1);
        let mut last = String::new();
        for _ in 0..5 {
            let mut dom = VirtualDom::new(app);
            dom.rebuild_in_place();
            let mut cx = Context::from_waker(Waker::noop());
            let (mut worst, mut frames) = (Duration::ZERO, 0);
            loop {
                let started = std::time::Instant::now();
                let ready = {
                    let mut work = std::pin::pin!(dom.wait_for_work());
                    work.as_mut().poll(&mut cx)
                };
                if ready == Poll::Pending {
                    break;
                }
                dom.render_immediate_to_vec();
                worst = worst.max(started.elapsed());
                frames += 1;
                assert!(frames < 10_000, "the highlighter never went idle");
            }
            if worst <= budget {
                return;
            }
            last = format!("worst frame {worst:?} of {frames}, budget {budget:?}");
        }
        panic!("{last}");
    }

    // Grammars load per language, when a block in that language first
    // renders; a page that shows no code block, or blocks in one language, decodes no
    // other grammar.
    #[test]
    fn fr37_21_a_grammar_loads_only_when_a_block_in_its_language_renders() {
        use dioxus_core::{Element, VirtualDom};

        fn nothing() -> Element {
            resume();
            Ok(dioxus_core::VNode::placeholder())
        }
        fn kotlin_only() -> Element {
            resume();
            dioxus_core::use_hook(|| {
                let code = "val x = 1\n";
                inline::run(
                    key_of("kotlin", code),
                    "kotlin",
                    Arc::from(code),
                    Box::new(|_, _| {}),
                );
            });
            Ok(dioxus_core::VNode::placeholder())
        }

        // Thread-local state: each test runs on its own thread, so this one starts cold.
        let mut dom = VirtualDom::new(nothing);
        dom.rebuild_in_place();
        assert!(
            supported_languages().all(|language| !inline::is_warm(language)),
            "a page without code blocks decoded a grammar"
        );

        let mut dom = VirtualDom::new(kotlin_only);
        dom.rebuild_in_place();
        assert!(
            inline::is_warm("kotlin"),
            "kotlin was not decoded in the block's first render"
        );
        for language in supported_languages().filter(|language| *language != "kotlin") {
            assert!(
                !inline::is_warm(language),
                "{language} was decoded for a kotlin block"
            );
        }
    }

    /// Measures what the highlighter costs on this machine and holds the web slice to the
    /// streaming frame: every slice of `SLICE_BYTES` over a 5000 line Rust block must
    /// colour in 1 ms or less. It also prints the grammar set's load, each language's
    /// first line (its grammar decoded and its first regexes compiled), the steady cost
    /// of each slice size, and the cost of one long line.
    ///
    /// Wall-clock times mean something only in a release build, so this test exists only
    /// under the `measure` feature, and CI runs it in its own step:
    /// `cargo test --release -p dioxus-compose-markdown --features measure --lib
    /// fr37_21_measured_web_slice -- --nocapture`.
    /// What the reference workload takes on the reference Mac, the machine the 1 ms
    /// streaming frame is defined on, in nanoseconds.
    ///
    /// Recorded on the reference Mac with `DXC_MEASURE_RECORD=1` (see the test below),
    /// from the printed `reference workload: <nanos> ns` line. Record it again there if
    /// the reference workload changes.
    #[cfg(feature = "measure")]
    const REFERENCE_WORKLOAD_NANOS: u64 = 323_125;

    /// How many times each timed workload runs after its warm-up. The minimum of the runs
    /// is kept, because noise (another process, a frequency step) only ever adds time.
    #[cfg(feature = "measure")]
    const MEASURE_RUNS: usize = 15;

    /// A fixed, single-threaded, CPU-bound yardstick for how fast the machine running the
    /// test is. It tokenises an embedded Rust-like corpus by hand (identifiers, numbers,
    /// strings, comments, punctuation), which is the same kind of work the highlighter
    /// does, but it shares no code with the highlighter: a regression in the highlighter
    /// must not slow the yardstick too, or the bound would grow with the regression and
    /// hide it.
    #[cfg(feature = "measure")]
    fn reference_workload(corpus: &[u8]) -> u64 {
        let mut hash = 0xcbf2_9ce4_8422_2325u64;
        let mut mix = |kind: u64, start: usize, end: usize| {
            hash ^= kind ^ ((end - start) as u64) << 8;
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        };
        let mut at = 0;
        while at < corpus.len() {
            let start = at;
            let byte = corpus[at];
            let kind = if byte.is_ascii_alphabetic() || byte == b'_' {
                while at < corpus.len()
                    && (corpus[at].is_ascii_alphanumeric() || corpus[at] == b'_')
                {
                    at += 1;
                }
                1
            } else if byte.is_ascii_digit() {
                while at < corpus.len()
                    && (corpus[at].is_ascii_alphanumeric() || corpus[at] == b'.')
                {
                    at += 1;
                }
                2
            } else if byte == b'"' {
                at += 1;
                while at < corpus.len() && corpus[at] != b'"' {
                    at += if corpus[at] == b'\\' { 2 } else { 1 };
                }
                at = (at + 1).min(corpus.len());
                3
            } else if corpus[at..].starts_with(b"//") {
                while at < corpus.len() && corpus[at] != b'\n' {
                    at += 1;
                }
                4
            } else if byte.is_ascii_whitespace() {
                while at < corpus.len() && corpus[at].is_ascii_whitespace() {
                    at += 1;
                }
                5
            } else {
                at += 1;
                6
            };
            mix(kind, start, at);
        }
        hash
    }

    /// The fastest of `MEASURE_RUNS` runs of the reference workload, after one warm-up.
    #[cfg(feature = "measure")]
    fn time_reference_workload() -> std::time::Duration {
        use std::hint::black_box;
        use std::time::Instant;
        const CORPUS_LINE: &str = concat!(
            "    let total: u64 = items.iter().map(|item| item.weight * 3 + 0x1f).sum();",
            " // a \"quoted\" note\n",
            "    println!(\"{total} at {}\", 1.5e3);\n",
        );
        let corpus = CORPUS_LINE.repeat(2000);
        let _ = black_box(reference_workload(black_box(corpus.as_bytes())));
        (0..MEASURE_RUNS)
            .map(|_| {
                let started = Instant::now();
                let _ = black_box(reference_workload(black_box(corpus.as_bytes())));
                started.elapsed()
            })
            .min()
            .expect("MEASURE_RUNS is not zero")
    }

    ///
    /// The 1 ms is defined on the reference Mac. Before the slices, the test times
    /// `reference_workload` and scales the frame by this machine's time over
    /// `REFERENCE_WORKLOAD_NANOS`, so the bound is exactly 1 ms on the reference Mac and
    /// the same ratio on a slower or faster runner. The factor is not clamped: a faster
    /// machine gets a tighter bound, which is the same budget relative to its speed. With
    /// `DXC_MEASURE_RECORD=1` it prints `reference workload: <nanos> ns` for recording.
    #[cfg(feature = "measure")]
    #[test]
    fn fr37_21_measured_web_slice_stays_within_the_streaming_frame() {
        const STREAMING_FRAME: std::time::Duration = std::time::Duration::from_millis(1);
        use std::time::Instant;
        let recording = std::env::var("DXC_MEASURE_RECORD").is_ok_and(|value| value == "1");
        let reference = time_reference_workload();
        println!("reference workload: {} ns", reference.as_nanos());
        let factor = reference.as_nanos() as f64 / REFERENCE_WORKLOAD_NANOS as f64;
        let bound = STREAMING_FRAME.mul_f64(factor);
        println!(
            "runner reference workload {reference:?}, reference Mac {:?}, factor {factor:.3}, \
             scaled bound {bound:?}",
            std::time::Duration::from_nanos(REFERENCE_WORKLOAD_NANOS)
        );
        let started = Instant::now();
        let set = two_face::syntax::extra_newlines();
        println!("grammar set load: {:?}", started.elapsed());
        let started = Instant::now();
        let _ = engine::Slices::new("rust", Arc::from(""));
        println!(
            "grammar set load through the engine: {:?}",
            started.elapsed()
        );
        for language in supported_languages() {
            let started = Instant::now();
            let mut slices =
                engine::Slices::new(language, Arc::from("x = 1 // a\n")).expect(language);
            slices.step(usize::MAX);
            let first = started.elapsed();
            let started = Instant::now();
            let mut slices =
                engine::Slices::new(language, Arc::from("y = 2 // b\n")).expect(language);
            slices.step(usize::MAX);
            println!(
                "first line {language}: {first:?} (again: {:?})",
                started.elapsed()
            );
        }
        let code = big_block(5000, 0);
        let _ = highlight("rust", &code);
        let mut web_worst = None;
        for bytes in [256usize, 512, 1024, 2048, 4096] {
            let mut slices = engine::Slices::new("rust", Arc::from(code.as_str())).expect("rust");
            let (mut worst, mut total, mut count) =
                (std::time::Duration::ZERO, std::time::Duration::ZERO, 0u32);
            while !slices.is_done() {
                let started = Instant::now();
                slices.step(bytes);
                let took = started.elapsed();
                worst = worst.max(took);
                total += took;
                count += 1;
            }
            println!(
                "slice {bytes} B: worst {worst:?}, mean {:?}, {count} slices",
                total / count
            );
            if bytes == SLICE_BYTES {
                web_worst = Some(fastest_worst_pass(&code));
            }
        }
        use two_face::re_exports::syntect::parsing::ParseState;
        let rust = set.find_syntax_by_token("rs").expect("rust");
        let mut warm = ParseState::new(rust);
        let _ = warm.parse_line("let s = \"a\";\n", &set);
        for long in [1024usize, 4096, 16_384] {
            let line = format!("let s = \"{}\";\n", "a b(c) 'd' 1.5 ".repeat(long / 16));
            let mut state = ParseState::new(rust);
            let started = Instant::now();
            let _ = state.parse_line(&line, &set);
            println!(
                "one line of {} B: {:?} (LINE_LIMIT {LINE_LIMIT})",
                line.len(),
                started.elapsed()
            );
        }
        let web_worst = web_worst.expect("the slice sizes above include SLICE_BYTES");
        if recording {
            println!("slowest {SLICE_BYTES} B slice: {} ns", web_worst.as_nanos());
        }
        println!(
            "slowest {SLICE_BYTES} B slice {web_worst:?} against the scaled bound {bound:?} \
             ({STREAMING_FRAME:?} x {factor:.3})"
        );
        assert!(
            web_worst <= bound,
            "the slowest {SLICE_BYTES} byte slice took {web_worst:?}, longer than the \
             {bound:?} a streaming frame allows on this machine ({STREAMING_FRAME:?} on the \
             reference Mac, scaled by {factor:.3})"
        );
    }

    /// The slowest `SLICE_BYTES` slice of one pass over `code`, as the fastest of
    /// `MEASURE_RUNS` passes: each pass keeps its worst slice, and noise only ever makes a
    /// pass slower, so the minimum is the pass least disturbed by the rest of the machine.
    #[cfg(feature = "measure")]
    fn fastest_worst_pass(code: &str) -> std::time::Duration {
        use std::time::Instant;
        (0..MEASURE_RUNS)
            .map(|_| {
                let mut slices = engine::Slices::new("rust", Arc::from(code)).expect("rust");
                let mut worst = std::time::Duration::ZERO;
                while !slices.is_done() {
                    let started = Instant::now();
                    slices.step(SLICE_BYTES);
                    worst = worst.max(started.elapsed());
                }
                worst
            })
            .min()
            .expect("MEASURE_RUNS is not zero")
    }
}
