//! A Dioxus tree placed inside a compose-rust composition.
//!
//! An application whose screens are compose-rust composables runs on a [`Recomposer`].
//! [`DioxusView`] is a composable like any other as far as the composition can tell: a
//! `Box` whose size the parent's layout decides. Inside it is a Dioxus app of its own, a
//! `VirtualDom` and a [`ComposeRenderer`] writing into the same batch with node ids and
//! handler ids from a range of their own, so they never collide with the ones the
//! composition hands out. It is the same arrangement `HtmlView` uses for an HTML page in a
//! Dioxus tree, one level out.
//!
//! The Host drives one runtime, so the composition has to be launched with
//! [`composition_runtime`], which wraps the `Recomposer` and runs every Dioxus tree after
//! it in the same call. An event whose handler id falls in a tree's range goes to that
//! tree; everything else goes to the composition.
//!
//! A tree inside a compose-rust `Window` belongs to that window: `use_window_size`,
//! `use_zoom` and `current_window` read it, and a command a handle sends to it is written
//! for it.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::mem::ManuallyDrop;
use std::pin::pin;
use std::task::{Context, Poll};

use compose_rust::protocol::{HostEvent, Mutation, PropertyValue, ProtocolError};
use compose_rust::schema::PropertyKind;
use compose_rust::ui::Modifier;
use compose_rust::{Batch, Composable, Recomposer, Runtime};
use dioxus_core::{Element, ScopeId, VirtualDom};

use crate::hooks::{ActiveWindowGuard, PendingWindowCommand};
use crate::renderer::ComposeRenderer;

/// The first renderer node id a Dioxus tree in a composition may use. The composition
/// numbers its nodes up from one and stays far below this, and the widget trees and HTML
/// islands inside a tree take theirs from above it.
const TREE_NODE_BASE: u32 = 0x2000_0000;
/// How many renderer nodes one tree may create before it reuses ids.
const TREE_NODE_SPAN: u32 = 0x0010_0000;
/// The first handler id a tree may use.
const TREE_HANDLER_BASE: u64 = 1 << 56;
/// How many handlers one tree may give out.
const TREE_HANDLER_SPAN: u64 = 1 << 32;
/// How many trees one composition can hold at once. The node ranges end below the widget
/// trees' first id.
const TREE_SLOTS: u32 = 256;

/// The window a tree sits in, as its components read it. Provided at the tree's root, so
/// it holds for every scope of the tree and for nothing outside it.
#[derive(Clone, Copy)]
pub(crate) struct TreeWindow(pub(crate) u32);

/// The window of the tree the calling component is in, when it is in one: for an HTML page
/// or a widget tree made inside it, which is a `VirtualDom` of its own and would otherwise
/// not know which window it draws in. Its scope ids are its own too, so the window cannot be
/// looked up by scope the way the main tree's is.
pub(crate) fn enclosing_tree_window() -> Option<TreeWindow> {
    dioxus_core::Runtime::try_current()
        .as_ref()
        .and_then(|runtime| runtime.try_current_scope_id())?;
    dioxus_core::try_consume_context::<TreeWindow>()
}

/// One Dioxus tree and where it hangs in the composition.
struct Tree {
    dom: VirtualDom,
    renderer: ComposeRenderer,
    /// The id range the tree writes in, released with the tree.
    slot: u32,
    /// The size token of the composition's box the tree hangs under.
    token: u32,
    /// The `Window` node the box is in, or 0 outside any window.
    window: u32,
    /// The tree has been built into a batch.
    built: bool,
    /// The renderer node the tree's root was inserted under, once it was.
    attached_to: Option<u32>,
    /// The tree's app has work of its own to run.
    dirty: bool,
}

#[derive(Default)]
struct Registry {
    /// Dropped one by one as their handles go, never with the thread: a `VirtualDom` hands its
    /// signals back to a thread local of its own on drop, and when the thread ends that one may
    /// be gone first, where the panic ends the process.
    trees: ManuallyDrop<HashMap<u32, Tree>>,
    next_id: u32,
    next_slot: u32,
    free_slots: Vec<u32>,
}

impl Registry {
    fn take_slot(&mut self) -> Option<u32> {
        if let Some(slot) = self.free_slots.pop() {
            return Some(slot);
        }
        (self.next_slot < TREE_SLOTS).then(|| {
            let slot = self.next_slot;
            self.next_slot += 1;
            slot
        })
    }
}

thread_local! {
    static REGISTRY: RefCell<Registry> = RefCell::new(Registry::default());
    /// How many composition runtimes are alive to drive the trees. A `DioxusView` composed
    /// under a plain `Recomposer` would never be drawn, which is said rather than left blank.
    /// A count, because a resync makes the new runtime before it drops the old one.
    static DRIVERS: Cell<u32> = const { Cell::new(0) };
}

/// Makes a tree for `app` under the box named `token` in `window`, and returns its id.
fn register(app: fn() -> Element, token: u32, window: u32) -> Option<u32> {
    REGISTRY.with_borrow_mut(|registry| {
        let slot = registry.take_slot()?;
        registry.next_id += 1;
        let id = registry.next_id;
        let dom = VirtualDom::new(app);
        dom.provide_root_context(TreeWindow(window));
        registry.trees.insert(
            id,
            Tree {
                dom,
                renderer: ComposeRenderer::with_id_bases(
                    TREE_NODE_BASE + slot * TREE_NODE_SPAN,
                    TREE_HANDLER_BASE + u64::from(slot) * TREE_HANDLER_SPAN,
                ),
                slot,
                token,
                window,
                built: false,
                attached_to: None,
                dirty: false,
            },
        );
        Some(id)
    })
}

/// Drops the tree `id`: its scopes, tasks and hooks go with its `VirtualDom`. Its nodes
/// went with the box the composition removed, so nothing is written.
fn release(id: u32) {
    // The thread may be shutting down, in which case the registry is already gone.
    let _ = REGISTRY.try_with(|registry| {
        let tree = registry.try_borrow_mut().ok().and_then(|mut registry| {
            let tree = registry.trees.remove(&id)?;
            registry.free_slots.push(tree.slot);
            Some(tree)
        });
        // Dropping a `VirtualDom` runs the drop of every hook it holds, which may reach
        // back into this module, so it happens after the borrow ends.
        drop(tree);
    });
}

/// A Dioxus app inside a compose-rust composition: Compose Multiplatform's
/// `ComposeView`, from the other side.
///
/// `app` is a Dioxus component written with the Compose widgets, the HTML elements, or
/// both (an `HtmlView` inside it works as it does anywhere). It is laid out in a `Box`
/// that `modifier` sizes; give it `fill_max_size()` to fill a window. The composition has
/// to be launched with [`composition_runtime`].
///
/// ```no_run
/// use compose_rust::runtime::{Composable, mutable_state_of, remember};
/// use compose_rust::ui::{Modifier, Window};
/// use dioxus_compose::{DioxusView, composition_runtime};
///
/// mod editor {
///     use dioxus_compose::prelude::*;
///
///     pub fn root() -> Element {
///         rsx! { Text { text: "Editor" } }
///     }
/// }
///
/// #[Composable]
/// fn shell() {
///     let editor_open = remember(|| mutable_state_of(true));
///     if editor_open.get() {
///         Window!(move || editor_open.set(false), title = "Editor", {
///             DioxusView(editor::root, Modifier.fill_max_width().fill_max_height());
///         });
///     }
/// }
///
/// fn main() {
///     compose_rust::LaunchBuilder::new()
///         .windows()
///         .launch_runtime(composition_runtime(shell));
/// }
/// ```
///
/// (`no_run`: `launch_runtime` starts the renderer's event loop and returns only when the
/// last window closes, so the example is compiled and not run.)
#[Composable]
pub fn DioxusView(app: fn() -> Element, modifier: Modifier) {
    let size = compose_rust::runtime::remember_node_size();
    let token = size.token();
    let window = compose_rust::windows::current_window().map_or(0, |window| window.id());
    let id = compose_rust::runtime::remember(move || register(app, token as u32, window));
    compose_rust::runtime::disposable_effect(id, move || {
        compose_rust::runtime::on_dispose(move || {
            if let Some(id) = id {
                release(id);
            }
        })
    });
    if id.is_some() && DRIVERS.with(Cell::get) == 0 && cfg!(debug_assertions) {
        eprintln!(
            "dioxus-compose: a DioxusView was composed, but the composition was not \
             launched with dioxus_compose::composition_runtime, so its tree is never drawn"
        );
    }
    // `Box!` expands into a call to `Box`, so the composable has to shadow std's here.
    use compose_rust::ui::Box;
    compose_rust::ui::Box!(modifier = modifier.observe_size_every_dp(token));
}

/// Builds or updates every tree and hangs each under the box it belongs to, writing into
/// `batch`. `host_of` names the renderer node of a box by its size token.
fn render_trees(batch: &mut Batch, host_of: &dyn Fn(u32) -> Option<u32>) {
    REGISTRY.with_borrow_mut(|registry| {
        for tree in registry.trees.values_mut() {
            let _window = ActiveWindowGuard::enter(tree.window);
            std::mem::swap(tree.renderer.batch_mut(), batch);
            if tree.built {
                tree.dom.render_immediate(&mut tree.renderer);
            } else {
                tree.dom.rebuild(&mut tree.renderer);
                tree.built = true;
            }
            tree.dirty = false;
            // An HTML page inside the tree draws with it.
            crate::html_view::draw_islands(&mut tree.renderer);
            tree.renderer.sync_active_descendants();
            std::mem::swap(tree.renderer.batch_mut(), batch);
            if tree.attached_to.is_none()
                && let (Some(root), Some(host)) = (tree.renderer.root_node(), host_of(tree.token))
            {
                batch.write(Mutation::Insert {
                    parent_id: host,
                    node_id: root,
                    index: 0,
                });
                tree.attached_to = Some(host);
            }
        }
        // What the application asked of its code editor handles goes to the tree whose
        // renderer carries each handle. A request for an editor inside an HTML page in a
        // tree waits for that page to draw; a handle nothing carries is dropped.
        crate::hooks::drain_edits_keeping(|request| {
            let token = request.token();
            if let Some(tree) = registry
                .trees
                .values_mut()
                .find(|tree| tree.renderer.editor_node(token).is_some())
            {
                std::mem::swap(tree.renderer.batch_mut(), batch);
                tree.renderer.apply_editor_request(request);
                std::mem::swap(tree.renderer.batch_mut(), batch);
                return true;
            }
            match crate::html_widget::owner_of_editor(token) {
                Some(owner) => !crate::html_view::mark_owner_dirty(owner),
                None => true,
            }
        });
    });
}

/// Hands an event to the tree whose handler it names. `None` when no tree gave the handler
/// out, which means it is the composition's.
fn route_event(event: &HostEvent<'_>) -> Option<Result<i64, ProtocolError>> {
    REGISTRY.with_borrow_mut(|registry| {
        let tree = registry
            .trees
            .values_mut()
            .find(|tree| tree.renderer.handler(event.handler_id).is_some())?;
        let _window = ActiveWindowGuard::enter(tree.window);
        tree.dirty = true;
        Some(crate::host::deliver_event(
            &mut tree.dom,
            &tree.renderer,
            event,
        ))
    })
}

/// The size token of a node a tree asked to have measured.
fn tree_size_token(node_id: u32) -> Option<u32> {
    REGISTRY.with_borrow(|registry| {
        registry
            .trees
            .values()
            .find_map(|tree| tree.renderer.size_token(node_id))
    })
}

/// Asks every tree whether it has work. Every tree is polled even after one is ready, so
/// each registers the waker.
fn poll_trees(context: &mut Context<'_>) -> bool {
    REGISTRY.with_borrow_mut(|registry| {
        let mut ready = false;
        for tree in registry.trees.values_mut() {
            let work = tree.dom.wait_for_work();
            let mut work = pin!(work);
            if work.as_mut().poll(context).is_ready() {
                tree.dirty = true;
                ready = true;
            }
        }
        ready
    })
}

/// Where a Host-answered callback was registered: the Dioxus runtime that was current (a
/// tree, or an HTML page or widget tree inside one), held weakly so a callback never keeps a
/// closed window's tree alive.
struct RegisteredIn {
    runtime: std::rc::Weak<dioxus_core::Runtime>,
}

impl compose_rust::runtime::CallbackContext for RegisteredIn {
    /// Runs `f` in the root scope of the runtime that registered it, where the tree's
    /// window and contexts are. A runtime that is gone (its window closed) runs nothing: the
    /// answer is dropped, never delivered to another tree.
    fn enter(&self, f: &mut dyn FnMut()) {
        if let Some(runtime) = self.runtime.upgrade() {
            runtime.in_scope(ScopeId::ROOT, f);
        }
    }
}

/// Captures the Dioxus runtime a callback is being registered in, for compose-rust to run
/// the callback there later. Outside every Dioxus runtime (the composition's own code) there
/// is nothing to capture, and the callback runs in the composition as before.
fn capture_registering_tree() -> Option<Box<dyn compose_rust::runtime::CallbackContext>> {
    let runtime = dioxus_core::Runtime::try_current()?;
    Some(Box::new(RegisteredIn {
        runtime: std::rc::Rc::downgrade(&runtime),
    }))
}

/// `callback`, to be run where it is asked for now, for an answer whose request is numbered
/// later, once no runtime is current any more. Like compose-rust's own capture it runs nothing
/// when the runtime that asked is gone.
pub(crate) fn in_registering_tree<T: 'static>(
    callback: impl FnOnce(T) + 'static,
) -> Box<dyn FnOnce(T)> {
    let Some(context) = capture_registering_tree() else {
        return Box::new(callback);
    };
    Box::new(move |answer| {
        let mut call = Some((callback, answer));
        context.enter(&mut || {
            if let Some((callback, answer)) = call.take() {
                callback(answer);
            }
        });
    })
}

/// Writes the window commands the trees' handles sent (`focus`, `set_theme`,
/// `set_zoom_level`) for the composition's windows they name.
fn flush_window_commands(batch: &mut Batch, is_window: &dyn Fn(u32) -> bool) {
    crate::hooks::drain_window_commands(|command| match command {
        PendingWindowCommand::Focus(node_id) if is_window(node_id) => {
            batch.write(Mutation::FocusWindow { node_id });
        }
        PendingWindowCommand::Theme(node_id, theme) if is_window(node_id) => {
            batch.write(Mutation::SetWindowTheme { node_id, theme });
        }
        PendingWindowCommand::ZoomLevel(node_id, level) if is_window(node_id) => {
            batch.write(Mutation::SetProp {
                node_id,
                property: PropertyKind::WindowZoomLevel,
                value: PropertyValue::Integer(i64::from(level)),
            });
        }
        _ => {}
    });
}

/// A composition with Dioxus trees in it, as the Host's runtime.
pub struct CompositionRuntime {
    composition: Recomposer,
}

impl CompositionRuntime {
    /// A runtime for the composable `content`, composed by [`Runtime::rebuild`].
    pub fn new(content: fn()) -> Self {
        DRIVERS.with(|drivers| drivers.set(drivers.get() + 1));
        // Several trees answer to one Host, so a callback has to remember which one asked.
        compose_rust::runtime::set_callback_context(capture_registering_tree);
        Self {
            composition: Recomposer::new(content),
        }
    }

    /// Draws the trees after the composition wrote its records.
    fn finish(&mut self) {
        let hosts: HashMap<u32, u32> = self
            .composition
            .observed_nodes()
            .into_iter()
            .map(|(node, token)| (token, node))
            .collect();
        let composition = &mut self.composition;
        let mut batch = std::mem::take(composition.batch_mut());
        render_trees(&mut batch, &|token| hosts.get(&token).copied());
        flush_window_commands(&mut batch, &|node| composition.is_window(node));
        *composition.batch_mut() = batch;
    }
}

impl Drop for CompositionRuntime {
    /// When the last composition runtime goes, the trees go with it, while the thread's
    /// other storage is still there for their hooks to give their values back to. Left in
    /// the registry until the thread ends, a tree would be dropped after that storage and
    /// abort the thread.
    fn drop(&mut self) {
        let last = DRIVERS
            .try_with(|drivers| {
                let left = drivers.get().saturating_sub(1);
                drivers.set(left);
                left == 0
            })
            .unwrap_or(false);
        if !last {
            return;
        }
        // Nothing left to capture a tree for: callbacks registered from now on run as they
        // would in a plain composition.
        compose_rust::runtime::clear_callback_context();
        let _ = REGISTRY.try_with(|registry| {
            let trees = registry.try_borrow_mut().ok().map(|mut registry| {
                registry.free_slots.clear();
                registry.next_slot = 0;
                std::mem::take(&mut *registry.trees)
            });
            // Dropped after the borrow ends, for the same reason as in `release`.
            drop(trees);
        });
    }
}

impl Runtime for CompositionRuntime {
    fn batch(&self) -> &Batch {
        self.composition.batch()
    }

    fn batch_mut(&mut self) -> &mut Batch {
        self.composition.batch_mut()
    }

    fn rebuild(&mut self) {
        Runtime::rebuild(&mut self.composition);
        self.finish();
    }

    fn render(&mut self, frame_time_nanos: Option<u64>) {
        let _call = frame_call!(Render);
        crate::html::set_frame_time(frame_time_nanos);
        Runtime::render(&mut self.composition, frame_time_nanos);
        self.finish();
        crate::html::set_frame_time(None);
    }

    fn handle_event(&mut self, event: &HostEvent<'_>) -> Result<i64, ProtocolError> {
        let _call = frame_call!(Event);
        let result = {
            let _span = frame_phase!(EventHandler);
            if let Some(result) = crate::html_view::route_event(event) {
                result
            } else if let Some(result) = route_event(event) {
                result
            } else {
                self.composition.handle_event(event)
            }
        };
        frame_event_failed!(result);
        result
    }

    fn size_token(&self, node_id: u32) -> Option<u32> {
        Runtime::size_token(&self.composition, node_id).or_else(|| tree_size_token(node_id))
    }

    fn is_window(&self, node_id: u32) -> bool {
        Runtime::is_window(&self.composition, node_id)
    }

    fn poll_work(&mut self, context: &mut Context<'_>) -> Poll<()> {
        let _call = frame_call!(Poll);
        // The Host closes the batch after this call, and this is the last place the frame
        // can see it.
        frame_probe_batch!(self.composition.batch_mut());
        let _span = frame_phase!(PollWork);
        let outer = self.composition.poll_work(context);
        // Every tree and island is polled whether or not the composition has work, so
        // each one has registered the waker.
        let trees = poll_trees(context);
        let islands = crate::html_view::poll_islands(context);
        if outer.is_ready() || trees || islands {
            Poll::Ready(())
        } else {
            Poll::Pending
        }
    }

    /// A Host-answered callback runs in the composition's context. One a Dioxus tree
    /// registered is then entered in that tree by compose-rust, through the context
    /// [`capture_registering_tree`] took when it was stored.
    fn run_in_context(&mut self, action: &mut dyn FnMut()) {
        self.composition.run_in_context(action);
    }
}

/// The runtime factory for a composition that holds Dioxus trees: what
/// `compose_rust::LaunchBuilder::launch_runtime` takes in place of a plain composable.
pub fn composition_runtime(content: fn()) -> impl Fn() -> Box<dyn Runtime> + Send + Sync + 'static {
    move || Box::new(CompositionRuntime::new(content)) as Box<dyn Runtime>
}
