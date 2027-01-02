package dev.darkpyonix.composerust.ui.node

import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateListOf
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshots.Snapshot
import dev.darkpyonix.composerust.foundation.ChromeInsets
import dev.darkpyonix.composerust.foundation.MessageQueue
import dev.darkpyonix.composerust.foundation.ScrollPort
import dev.darkpyonix.composerust.foundation.ScrollReports
import dev.darkpyonix.composerust.foundation.ScrollRequest
import dev.darkpyonix.composerust.foundation.SHEET_DETENT_MASK
import dev.darkpyonix.composerust.foundation.backdropIsDrawable
import dev.darkpyonix.composerust.ui.maskFlagsAreKnown
import dev.darkpyonix.composerust.foundation.RichTextModel
import dev.darkpyonix.composerust.foundation.ROLE_BODY
import dev.darkpyonix.composerust.foundation.ROLE_MONOSTYLED
import dev.darkpyonix.composerust.foundation.LIST_NONE
import dev.darkpyonix.composerust.foundation.LIST_NUMBERED
import dev.darkpyonix.composerust.protocol.ScrollWire
import dev.darkpyonix.composerust.protocol.ContentScale
import dev.darkpyonix.composerust.protocol.FormatOp
import dev.darkpyonix.composerust.protocol.Mutation
import dev.darkpyonix.composerust.protocol.OverlayTokens
import dev.darkpyonix.composerust.protocol.Paint
import dev.darkpyonix.composerust.protocol.PropertyKind
import dev.darkpyonix.composerust.protocol.PropertyValue
import dev.darkpyonix.composerust.protocol.SpanMetric
import dev.darkpyonix.composerust.protocol.SpanMetricRecords
import dev.darkpyonix.composerust.protocol.TextAlign
import dev.darkpyonix.composerust.protocol.Theme
import dev.darkpyonix.composerust.protocol.Window
import dev.darkpyonix.composerust.protocol.WindowMode
import dev.darkpyonix.composerust.protocol.WidgetKind
import dev.darkpyonix.composerust.protocol.Modifier as ProtocolModifier
import dev.darkpyonix.composerust.foundation.code.CodeEditorModel
import dev.darkpyonix.composerust.foundation.code.CodePosition
import dev.darkpyonix.composerust.foundation.code.DocumentHistories
import dev.darkpyonix.composerust.foundation.codeEvents
import dev.darkpyonix.composerust.foundation.contentPaddingDp
import dev.darkpyonix.composerust.foundation.wordWrapRule
import dev.darkpyonix.composerust.foundation.fontFeatureSettings
import dev.darkpyonix.composerust.foundation.spanFontFeatureSettings
import dev.darkpyonix.composerust.protocol.CodeEditorRecords
import dev.darkpyonix.composerust.protocol.HostEvent
import dev.darkpyonix.composerust.protocol.WebViewWire
import dev.darkpyonix.composerust.foundation.WebViewNode
import dev.darkpyonix.composerust.ui.SEMANTICS_STATE_MASK

/**
 * Text the Host pushed into a TextField with `SetText`.
 *
 * The field is uncontrolled: the Renderer owns the edit value and the composition state, and
 * this is the only way the Host changes it. If an IME composition is in progress the change
 * waits until the composition commits, because replacing text mid-composition destroys the
 * syllable being assembled.
 */
data class HostText(
    val text: String,
    val selectionStart: Int,
    val selectionEnd: Int,
    /** Increments on every `SetText`, so re-sending the same text still applies. */
    val revision: Long,
)

/**
 * The most the requests waiting on one rich text field may hold, in bytes: about 1 MiB.
 *
 * A request waits on its node until the field's rich text model takes it. A field that is
 * composing, or off screen, does not take them at once, so without a limit a Host that keeps formatting or loading grows the queue for as long as
 * the node lives. A request that does not fit behind the ones already waiting is dropped and
 * said once, see [NodeTable.log]. A request that finds nothing waiting is always taken, so
 * one document larger than this still loads.
 */
internal const val MAX_PENDING_RICH_BYTES: Long = 1024L * 1024L

/** The length of a `FormatText` record. */
private const val FORMAT_TEXT_BYTES: Long = 20L

/** The length of a `SetRichText` record, without its text and its two arrays. */
private const val SET_RICH_TEXT_BYTES: Long = 40L

/**
 * Something the Host asked of a rich text field, in the order it was asked. The field's
 * rich text model takes them in turn; until then they wait on the node.
 */
internal sealed interface RichRequest {
    /**
     * What the request holds while it waits, which is what counts towards
     * [MAX_PENDING_RICH_BYTES]: its record, and for a document the text at two bytes a
     * UTF-16 unit and the two arrays.
     */
    val bytes: Long

    /** One `FormatText`: the operation, the value it takes and, for a colour, the paint. */
    data class Format(val op: FormatOp, val value: Int, val paint: Paint?) : RichRequest {
        override val bytes: Long get() = FORMAT_TEXT_BYTES
    }

    /**
     * One `SetRichText`: the document and the selection the Host gave, -1 and -1 for none.
     * The records are as sent and are checked against the text where they are applied.
     */
    class Load(
        val text: String,
        val characters: ByteArray,
        val paragraphs: ByteArray,
        val selectionStart: Int,
        val selectionEnd: Int,
    ) : RichRequest {
        override val bytes: Long
            get() = SET_RICH_TEXT_BYTES + 2L * text.length + characters.size + paragraphs.size
    }
}

/**
 * Why a `FormatText` cannot be applied, or null where it can: a value the operation does
 * not take, or a paint on an operation that is not a colour.
 */
internal fun formatTextProblem(op: FormatOp, value: Int, paint: Paint?): String? {
    if (paint != null && op != FormatOp.Color) return "a paint on $op, which takes none"
    val fits = when (op) {
        FormatOp.Bold, FormatOp.Italic, FormatOp.Underline, FormatOp.Strikethrough, FormatOp.Quote -> value in 0..2
        FormatOp.Color, FormatOp.Indent, FormatOp.Outdent -> value == 0
        FormatOp.Paragraph -> value in ROLE_BODY..ROLE_MONOSTYLED
        FormatOp.List -> value in LIST_NONE..LIST_NUMBERED
    }
    return if (fits) null else "$op does not take the value $value"
}

/**
 * One interpreted node. Each field is its own snapshot state, so a `SetProp` on one node
 * invalidates only the composables that read that node.
 */
class Node internal constructor(val id: Int, val widget: WidgetKind) {
    internal val props = mutableStateMapOf<PropertyKind, PropertyValue>()
    internal val modifiers = mutableStateListOf<ProtocolModifier>()
    internal val children = mutableStateListOf<Int>()
    internal var parentId: Int = NodeTable.ROOT_ID
    internal var hostText by mutableStateOf<HostText?>(null)
    internal var focusRequestRevision by mutableStateOf(0L)

    /** Whether a `TextField` keeps character and paragraph formatting (`RichText`). */
    internal val rich: Boolean get() = flag(PropertyKind.RichText, default = false)

    /** The handler that hears the formatting at the selection, or null. */
    internal val onTextFormat: Long? get() = handler(PropertyKind.OnTextFormat)

    /** The handler that hears the document, or null. */
    internal val onRichTextChanged: Long? get() = handler(PropertyKind.OnRichTextChanged)

    private val richQueue = ArrayList<RichRequest>()

    /**
     * What the Host asked of a rich text field and nothing has applied yet, oldest first.
     * Only a field with `RichText` on gets any. [queueRich] adds to it and
     * [takePendingRich] empties it.
     */
    internal val pendingRich: List<RichRequest> get() = richQueue

    /** What [pendingRich] holds, in bytes, kept as requests come and go so it is never summed. */
    internal var pendingRichBytes: Long = 0
        private set

    /**
     * Changes each time a request is added to [pendingRich], so the field that takes them
     * is told there is something to take.
     */
    internal var richRevision by mutableStateOf(0L)
        private set

    /** How many requests found no room since [pendingRich] was last taken. */
    internal var droppedRich: Int = 0
        private set

    /**
     * Adds [request] to the ones waiting, and answers whether it did. A request that does
     * not fit in [MAX_PENDING_RICH_BYTES] behind the ones already waiting is dropped and
     * counted. One that finds nothing waiting is taken whatever its size.
     */
    internal fun queueRich(request: RichRequest): Boolean {
        if (richQueue.isNotEmpty() && pendingRichBytes + request.bytes > MAX_PENDING_RICH_BYTES) {
            droppedRich++
            return false
        }
        richQueue += request
        pendingRichBytes += request.bytes
        richRevision++
        return true
    }

    /** Hands over the waiting requests, oldest first, and leaves room for new ones. */
    internal fun takePendingRich(): List<RichRequest> {
        val taken = richQueue.toList()
        richQueue.clear()
        pendingRichBytes = 0
        droppedRich = 0
        return taken
    }

    /**
     * The node's font features as Compose's `fontFeatureSettings` string, or null for none.
     * Made once when the `FontFeatureSettings` property changes and read as it is on every
     * frame after, so a text whose value changes builds no string for its features.
     */
    internal var fontFeatures by mutableStateOf<String?>(null)

    /**
     * The OpenType features runs of a `Text` name for themselves, as Compose's
     * `fontFeatureSettings` strings by run index, or null where no run names any or the
     * table could not be read. Made once when the `SpanFontFeatures` property changes and
     * read as it is on every composition, so drawing the text parses nothing.
     */
    internal var spanFontFeatures by mutableStateOf<Map<Int, String>?>(null)

    /**
     * The size and letter spacing runs of a `Text` set for themselves, by run index, or
     * null where no run sets any or the table could not be read. Made once when the
     * `SpanMetrics` property changes, so drawing the text parses nothing.
     */
    internal var spanMetrics by mutableStateOf<Map<Int, SpanMetric>?>(null)

    /**
     * What a `Text` node was last read as, kept so that reading it again when nothing it is
     * set from has changed allocates nothing. Null until it is first read. Not snapshot
     * state: whoever reads it compares it against the properties, which are.
     */
    internal var textInputCache: dev.darkpyonix.composerust.foundation.TextInputCache? = null

    /**
     * A code editor's document and everything over it. Created with the node and kept for
     * its life, because the document is the Renderer's from the moment it opens: the Host
     * feeds it through the node's properties and its edit records, and never replaces it.
     */
    internal val code: CodeEditorModel? =
        if (widget == WidgetKind.CodeEditor) CodeEditorModel() else null

    /**
     * What a scroll container holds for the Host's scroll requests and for its reports.
     * Created with the node, because a request can arrive in the batch that creates it.
     */
    internal val scroll: ScrollPort? = if (widget in NodeTable.SCROLL_CONTAINERS) ScrollPort(id) else null

    init {
        // An editor says its offset in an event of its own as well. The scroll report for
        // a move leaves with that event, so the port asks whether it is still to come.
        if (code != null) scroll?.companionOwes = code::owesScroll
    }

    /**
     * Count of active scroll requests that need to know where this node is drawn. Nothing
     * records that for a node nobody asked about, and overlapping requests on the same
     * target keep placement alive until the last request finishes.
     */
    private var placementWatchers by mutableIntStateOf(0)
    internal val placementWanted: Boolean get() = placementWatchers > 0
    internal var placement: androidx.compose.ui.layout.LayoutCoordinates? = null

    /**
     * The node's bounds in its window, in pixels, while placement is watched: a snapshot
     * value, so what reads it (an open popover placed beside this node) is told when the
     * node moves or changes size even though nothing else about it changed. Null while
     * unwatched, and while the node is not drawn.
     */
    internal var placedBounds by mutableStateOf<androidx.compose.ui.unit.IntRect?>(null)

    internal fun watchPlacement() {
        placementWatchers++
    }

    internal fun unwatchPlacement() {
        placementWatchers = (placementWatchers - 1).coerceAtLeast(0)
        if (placementWatchers == 0) {
            placement = null
            placedBounds = null
        }
    }

    /**
     * A `NativeView`'s platform view: the handle the Host attached, 0 for none. The view is
     * put into the window, and taken out, where the node is drawn.
     */
    internal var nativeHandle by androidx.compose.runtime.mutableLongStateOf(0L)

    /** The last `FocusNativeView` for this node, or null before one came. */
    internal var nativeFocusRequest by mutableStateOf<NativeFocusRequest?>(null)

    /**
     * A media player's playback: the platform's player, the state it reported last, and the
     * frame it drew last. Held by the node rather than by the composition, so that a player
     * moved to another parent goes on playing where it was; it is let go of when the node
     * is removed.
     */
    internal var media: dev.darkpyonix.composerust.foundation.MediaPlayback? = null

    /** `MediaAction` commands for this player not yet carried out, oldest first. */
    internal val mediaCommands = ArrayDeque<Mutation.MediaAction>()

    /** Moves each time a command is queued, so the player's composition hears of it. */
    internal var mediaCommandRevision by androidx.compose.runtime.mutableLongStateOf(0L)

    /**
     * Set once the Host removes the node. A modifier that outlives the node in composition
     * reads it before it sends anything, without looking the id up, which on a hot path such
     * as a scroll step would box the id on every call.
     */
    internal var removed = false

    /**
     * A `WebView`'s live view, while the node is composed: what its commands go to. Null
     * before the node is first drawn and after it leaves.
     */
    internal var webView: WebViewNode? = null
        set(value) {
            field = value
            if (value != null && webPending.isNotEmpty()) {
                val waiting = webPending.toList()
                webPending.clear()
                waiting.forEach { it(value) }
            }
        }

    /**
     * Commands for a `WebView` that came before its view did (in the batch that created the
     * node, say), in order, run when it arrives. Bounded, so a Host that keeps sending to a
     * node that is never drawn does not grow it for ever.
     */
    internal val webPending = ArrayList<(WebViewNode) -> Unit>()

    fun property(kind: PropertyKind): PropertyValue? = props[kind]

    fun text(kind: PropertyKind, default: String = ""): String =
        (props[kind] as? PropertyValue.Text)?.value ?: default

    fun flag(kind: PropertyKind, default: Boolean): Boolean =
        (props[kind] as? PropertyValue.Bool)?.value ?: default

    /** Handler ids arrive as integer property values. */
    fun handler(kind: PropertyKind): Long? = (props[kind] as? PropertyValue.Integer)?.value

    fun number(kind: PropertyKind): Float? = (props[kind] as? PropertyValue.Float)?.value

    /** The raw bytes of a byte-valued property, such as a Canvas command list. */
    fun bytes(kind: PropertyKind): ByteArray? = (props[kind] as? PropertyValue.Bytes)?.value
}

/** One node that hears a request to go back, and the handler it is sent to. */
data class BackTarget(val nodeId: Int, val handlerId: Long)

/**
 * A request to move keyboard focus into a platform view ([focus] true) or out of it. The
 * revision makes a second request of the same kind a new one.
 */
data class NativeFocusRequest(val focus: Boolean, val revision: Long)

/** A protocol violation that must become a `ProtocolError` event, never a crash. */
data class TableError(val code: Int, val message: String) {
    companion object {
        const val UNKNOWN_NODE = 1
        const val DUPLICATE_NODE = 2
        const val UNSUPPORTED_PROPERTY = 3
        const val INVALID_INDEX = 4
        const val UNKNOWN_ASSET = 5
        const val UNSUPPORTED_ASSET = 6
        const val UNREADABLE_ASSET = 7
        const val CYCLIC_INSERT = 8
        const val INVALID_PALETTE = 9
        const val INVALID_CHILDREN = 10
        const val INVALID_ANIMATION = 11
        /** A code editor record or edit whose range, version or kind could not be honoured. */
        const val INVALID_CODE_EDIT = 12
        /** A `Window` node placed anywhere but directly under the root. */
        const val MISPLACED_WINDOW = 13
        /** A node moved from the content of one `Window` into another, or out of its window. */
        const val MOVE_BETWEEN_WINDOWS = 14
        /** A file dialog request whose number is still waiting for its answer. The command is dropped. */
        const val DUPLICATE_FILE_DIALOG = 15
        /** A modifier whose value could not be honoured. The modifier is dropped. */
        const val INVALID_MODIFIER = 16
        /** An input or output request whose number is still waiting for its answer. The command is dropped. */
        const val DUPLICATE_IO_REQUEST = 17
        /** A file operation whose request number is still waiting for its answer. The command is dropped. */
        const val DUPLICATE_FILE_CALL = 18
        /** A scroll request for a node that is not a scroll container. The request is dropped. */
        const val NOT_SCROLLABLE = 19
        /** A scroll request whose values make no sense for the container. The request is dropped. */
        const val INVALID_SCROLL = 20
        /** A platform view command for a node that is not a `NativeView`. The command is dropped. */
        const val NOT_NATIVE_VIEW = 21
        /**
         * A platform view the window would not take: not a view of this platform, or one
         * already attached to another node. The command is dropped.
         */
        const val NATIVE_VIEW_REJECTED = 22
        /** A platform view command where the window has no place for platform views. The command is dropped. */
        const val NATIVE_VIEW_UNSUPPORTED = 23
        /** A font feature list that cannot be read. The text is drawn without features. */
        const val INVALID_FONT_FEATURES = 24
        /**
         * A table of the sizes and letter spacing a text's runs set that cannot be read, or
         * that names a run the text does not have. The text is drawn without it.
         */
        const val INVALID_SPAN_METRICS = 25
        /**
         * A rich text command whose value the operation does not take, or a document whose
         * runs or paragraphs do not hold together. The field keeps what it has.
         */
        const val INVALID_RICH_TEXT = 29
        /**
         * A web view command (44 to 48) for a node that is not a `WebView`, an unknown
         * `WebViewOp`, a length that does not add up, or an asset id nobody registered. The
         * record is dropped and the rest of the batch applies.
         */
        const val INVALID_WEB_COMMAND = 27
        /**
         * A media command for a node that is not a media player, a player given a URL and an
         * asset both, or an asset a player cannot open: not registered as bytes, or larger
         * than a player keeps. The command or the source is dropped.
         */
        const val INVALID_MEDIA_COMMAND = 28
        /**
         * A Canvas command that cannot be drawn: an unknown or retired tag, a path whose verbs
         * and points do not agree, data outside the list, a value that is not a finite number,
         * or a style or alignment nobody defined. That command is skipped, the rest of the list
         * is drawn, and the problem is reported once per list rather than once per frame.
         */
        const val INVALID_DRAW_COMMAND = 26
    }
}

/**
 * A set of node ids that stores and looks up plain `Int`s. Open addressing with linear probing,
 * at most half full. Zero marks an empty slot: it is the root's id, which no node has.
 */
internal class IntIdSet {
    private var slots = IntArray(64)
    var size = 0
        private set

    // Ids are handed out in order, so they are spread before the low bits pick a slot.
    private fun home(id: Int, mask: Int): Int = ((id * -1640531527) ushr 7) and mask

    /** The slot [id] is in, or the empty one it would go into. */
    private fun slotOf(id: Int): Int {
        val mask = slots.size - 1
        var at = home(id, mask)
        while (slots[at] != 0 && slots[at] != id) at = (at + 1) and mask
        return at
    }

    fun contains(id: Int): Boolean = id != 0 && slots[slotOf(id)] == id

    fun add(id: Int) {
        if (id == 0 || contains(id)) return
        if ((size + 1) * 2 > slots.size) {
            val old = slots
            slots = IntArray(old.size * 2)
            for (kept in old) if (kept != 0) slots[slotOf(kept)] = kept
        }
        slots[slotOf(id)] = id
        size++
    }

    fun remove(id: Int) {
        if (!contains(id)) return
        val mask = slots.size - 1
        var hole = slotOf(id)
        slots[hole] = 0
        size--
        // The ids after the hole move back into it where their search would otherwise stop there.
        var at = (hole + 1) and mask
        while (slots[at] != 0) {
            val fromHome = (at - home(slots[at], mask)) and mask
            if (fromHome >= ((at - hole) and mask)) {
                slots[hole] = slots[at]
                slots[at] = 0
                hole = at
            }
            at = (at + 1) and mask
        }
    }

    fun clear() {
        slots.fill(0)
        size = 0
    }
}

/**
 * The interpreted node tree.
 *
 * A whole batch is applied inside one `Snapshot.withMutableSnapshot` transaction by
 * [ComposeRustHost], so no intermediate tree state is ever drawn.
 */
/** The most bytes a media player keeps from an asset; anything longer is opened by URL. */
internal const val MEDIA_ASSET_LIMIT_BYTES = 16 * 1024 * 1024

class NodeTable {
    private val nodes = mutableStateMapOf<Int, Node>()

    /** The ids of [nodes] again, for [holds]. */
    private val nodeIds = IntIdSet()

    /** The code editors among them, so that what they report is collected without a walk of the tree. */
    private val codeNodes = LinkedHashMap<Int, Node>()

    /**
     * The same editors in the order they were created, walked by index at the end of every
     * batch. Walking the map would make an iterator per batch, and copying it, as this once
     * did, a list per batch, for as long as any editor exists.
     */
    private val codeNodeList = ArrayList<Node>()

    /** The undo histories of the documents the application named, kept past their editors. */
    internal val documentHistories = DocumentHistories()
    private val rootChildren = mutableStateListOf<Int>()
    private val errors = mutableListOf<TableError>()

    /**
     * Where a request that was dropped for want of room is said. It is a line for whoever is
     * developing the Host, not a protocol error: the Host did nothing the protocol forbids.
     * Tests replace it to read what was said.
     */
    var log: (String) -> Unit = { line -> println(line) }

    /**
     * The theme each `Window` node overrides the application's with. A window with
     * no entry follows [theme]. Dropped with the node, so a closed window leaves nothing here.
     */
    private val windowThemes = mutableStateMapOf<Int, Theme>()

    /** The `FocusWindow` commands of the batch just applied; the window manager drains them. */
    private val focusRequests = mutableListOf<Int>()

    /**
     * What applying a batch gave a code editor to say: the change an edit from the Host
     * made, or the edit it refused. Sent after the batch is applied, never in the middle of
     * it, so the Host is not entered while it is still writing.
     */
    private val outbox = mutableListOf<HostEvent>()

    /**
     * The registered assets. Pictures outlive the batch that carried them, so they are not
     * part of a node: a node names an id and the cache answers with what was registered.
     */
    val assets: AssetCache = AssetCache()

    /**
     * The transient messages the Host has asked to say, one line per window.
     *
     * Not part of the node tree, because a message is not part of the tree: it has a
     * lifetime rather than a position, and that lifetime is owned here. Each window has a
     * line of its own, so a message said in one window neither waits behind another
     * window's nor is drawn there. The line under [ROOT_ID] is the one window of a single
     * window application.
     */
    private val messageLines = mutableMapOf<Int, MessageQueue>()

    /** The main window's line: the one window of a single window application. */
    val messages: MessageQueue get() = messagesFor(ROOT_ID)

    /**
     * The line of messages the window [windowNodeId] draws, or the main window's for 0.
     *
     * The main window is the one window of a single window application, and the first
     * `Window` at the root of a multi-window one.
     */
    fun messagesFor(windowNodeId: Int): MessageQueue {
        val window = messageWindow(windowNodeId) ?: ROOT_ID
        return messageLines.getOrPut(window) { MessageQueue() }
    }

    /**
     * The line a window's content draws: its own, by its node id, or [ROOT_ID]'s for the
     * content of a single window application. Unlike [messagesFor] this never answers for
     * another window, so no message is drawn in two windows at once.
     */
    internal fun messageLine(windowNodeId: Int): MessageQueue =
        messageLines.getOrPut(windowNodeId) { MessageQueue() }

    /**
     * The window a message for [windowId] is said in: that window while it is open, and the
     * main window otherwise, so a message whose window has closed is still said somewhere.
     * Null when there is no window to say it in, which is a multi-window application with
     * every window closed.
     */
    private fun messageWindow(windowId: Int): Int? {
        if (windowId != ROOT_ID && nodes[windowId]?.widget == WidgetKind.Window) return windowId
        val main = rootChildren.firstOrNull { nodes[it]?.widget == WidgetKind.Window }
        if (main != null) return main
        return if (window?.mode == WindowMode.Windows) null else ROOT_ID
    }

    private fun showMessage(mutation: Mutation.ShowMessage) {
        val window = messageWindow(mutation.windowId) ?: return
        messageLines.getOrPut(window) { MessageQueue() }.post(
            mutation.handlerId,
            mutation.text,
            mutation.action,
            mutation.duration,
            mutation.vertical,
            mutation.horizontal,
            mutation.offsetDp,
        )
    }

    /**
     * What the screen's own chrome is using along the window's edges.
     *
     * Only a message reads it, and only so that it does not cover the destinations it is
     * drawn over. It is not part of the tree and never crosses the boundary.
     */
    val insets: ChromeInsets = ChromeInsets()

    /**
     * The notifications the Host has asked to show, and the platform's answers on their way
     * back.
     *
     * Not cleared with the tree. A resync throws the nodes away, but what is showing in the
     * notification centre and what the Host has been told about permission are still true,
     * and starting them over would tell the Host something it already knows or forget a
     * press that has not been delivered yet.
     */
    /**
     * The animations the Host handed over to play, and what each node shows because of
     * them. The Host is not called while they play unless an animation asked for events.
     */
    val animations: AnimationTable = AnimationTable(this)

    /**
     * Pointer input for the nodes that subscribed to it: who holds a press, and the moves
     * and wheel travel waiting for the next frame.
     */
    internal val pointers: dev.darkpyonix.composerust.foundation.PointerRouter =
        dev.darkpyonix.composerust.foundation.PointerRouter { id -> nodes.containsKey(id) }

    /** The nodes that carry a nested scroll connection, and the containers that fill in the wheel. */
    internal val nestedScroll: dev.darkpyonix.composerust.foundation.NestedScrollRegistry =
        dev.darkpyonix.composerust.foundation.NestedScrollRegistry()

    val notifications: dev.darkpyonix.composerust.ui.platform.NotificationCenter =
        dev.darkpyonix.composerust.ui.platform.NotificationCenter()

    /**
     * The file dialogs the Host has asked for, and their answers on the way back.
     *
     * Not cleared with the tree, for the reason the notifications are not: a request the Host
     * is waiting on is still owed its one answer after a resync.
     */
    val fileDialogs: dev.darkpyonix.composerust.ui.platform.FileDialogCenter =
        dev.darkpyonix.composerust.ui.platform.FileDialogCenter()

    /**
     * The operations the Host asked of files this side holds handles for, and their answers.
     * Not cleared with the tree, for the reason the dialogs are not: every request is owed its
     * one answer after a resync too.
     */
    val fileCalls: dev.darkpyonix.composerust.ui.platform.FileCallCenter =
        dev.darkpyonix.composerust.ui.platform.FileCallCenter()

    /**
     * Where the text the Host asks to copy goes. Not part of the tree and not cleared with
     * it: the clipboard is the platform's.
     */
    val clipboard: dev.darkpyonix.composerust.ui.platform.ClipboardWriter =
        dev.darkpyonix.composerust.ui.platform.ClipboardWriter()

    /**
     * The clipboard reads the Host asked for, each answered once with what the clipboard
     * held. Not part of the tree either.
     */
    val clipboardReads: dev.darkpyonix.composerust.ui.platform.ClipboardReader =
        dev.darkpyonix.composerust.ui.platform.ClipboardReader()

    /**
     * The storage operations the Host asked this side to carry out, each answered once.
     * Not cleared with the tree: a request the Host waits on is owed its answer after a
     * resync too.
     */
    val storage: dev.darkpyonix.composerust.ui.platform.StorageCenter =
        dev.darkpyonix.composerust.ui.platform.StorageCenter()

    /**
     * Counts the batches applied, so a scroll container can tell whether its own stated
     * move and a scroll request came in the same one.
     */
    private var batchSerial = 0L

    /**
     * The scroll reports waiting for the next frame, from the containers the Host listens to.
     * A report goes only to the handler the node still has in this table, so none is sent
     * for a node the Host removed or a handler it replaced.
     */
    internal val scrolls: ScrollReports = ScrollReports { port ->
        nodes[port.nodeId]?.takeIf { it.scroll === port }?.handler(PropertyKind.OnScrollChanged)
    }

    private var revision = 0L

    /**
     * The `NativeView` node each attached platform view handle belongs to. A handle is in one
     * place at a time, so a second node asking for it is refused.
     */
    private val nativeHandles = HashMap<Long, Int>()

    /**
     * The nodes that hear a request to go back. Kept beside the tree so that asking whether
     * a window has one, which a platform back hook does in every composition, is not a walk
     * of the tree.
     */
    private val backNodes = LinkedHashSet<Int>()

    /** Moves whenever [backNodes] or where one of them sits can have changed. */
    private var backRevision by mutableStateOf(0L)

    /**
     * Whether a node drawn in the window [windowId] hears a request to go back. Read in
     * composition, so what follows it is told when the answer changes.
     */
    internal fun hearsBack(windowId: Int): Boolean {
        // The read that subscribes. The set is not snapshot state, and the walk up from
        // each node is kept out of the reader's subscriptions: every change that can move
        // the answer moves the revision.
        val revision = backRevision
        return Snapshot.withoutReadObservation { revision >= 0L && backNodes.any { hearsBackIn(it, windowId) } }
    }

    /**
     * The handlers a request to go back in the window [windowId] is offered to, in order:
     * the innermost node that has one, then each of its ancestors that has one. Innermost
     * is deepest in the tree, and among equally deep nodes the one that comes last.
     */
    internal fun backChain(windowId: Int): List<BackTarget> {
        var innermost: Int? = null
        var innermostPath: List<Int>? = null
        for (candidate in backNodes) {
            if (!hearsBackIn(candidate, windowId)) continue
            val path = pathOf(candidate) ?: continue
            val best = innermostPath
            if (best == null || path.size > best.size || (path.size == best.size && comesAfter(path, best))) {
                innermost = candidate
                innermostPath = path
            }
        }
        val chain = mutableListOf<BackTarget>()
        var current = innermost ?: return chain
        var steps = nodes.size + 1
        while (current != ROOT_ID && steps-- > 0) {
            val node = nodes[current] ?: break
            node.handler(PropertyKind.OnBackRequested)?.let { chain += BackTarget(current, it) }
            current = node.parentId
        }
        return chain
    }

    /**
     * Whether [nodeId] is in the tree of the window [windowId] and on screen as far as the
     * tree says: a node under an overlay that is not open is not heard, because nothing of
     * it is drawn.
     */
    private fun hearsBackIn(nodeId: Int, windowId: Int): Boolean {
        if ((windowOf(nodeId) ?: ROOT_ID) != windowId) return false
        var current = nodes[nodeId]?.parentId ?: return false
        var steps = nodes.size + 1
        while (current != ROOT_ID && steps-- > 0) {
            val ancestor = nodes[current] ?: return false
            if (ancestor.widget in OVERLAYS && !ancestor.flag(PropertyKind.Open, default = false)) return false
            current = ancestor.parentId
        }
        return true
    }

    /** Where [nodeId] sits: the index of each node on the way down from the root to it. */
    private fun pathOf(nodeId: Int): List<Int>? {
        val path = ArrayList<Int>()
        var current = nodeId
        var steps = nodes.size + 1
        while (current != ROOT_ID && steps-- > 0) {
            val parent = nodes[current]?.parentId ?: return null
            val index = childrenOf(parent)?.indexOf(current) ?: return null
            if (index < 0) return null
            path.add(index)
            current = parent
        }
        path.reverse()
        return path
    }

    /** Whether the path [a] comes after [b] in the order the tree is drawn in. */
    private fun comesAfter(a: List<Int>, b: List<Int>): Boolean {
        for (index in 0 until minOf(a.size, b.size)) {
            if (a[index] != b[index]) return a[index] > b[index]
        }
        return a.size > b.size
    }

    /**
     * Increments on each `RequestFocus` for a node that is not a platform view, so a
     * platform view holding keyboard focus gives it back to the scene first.
     */
    var sceneFocusRevision by mutableStateOf(0L)
        private set

    /** Increments on each `RequestFocus(0)` so the root composition clears active focus. */
    var focusClearRevision by mutableStateOf(0L)
        private set

    /** Null until the Host sends its first `SetTheme` record. */
    var theme: Theme? by mutableStateOf(null)
        private set

    /** Null until the Host sends an overlay tokens record. */
    var overlayTokens: OverlayTokens? by mutableStateOf(null)
        private set

    /** Null until the Host sends its first `SetWindow` record. */
    var window: Window? by mutableStateOf(null)
        private set

    /**
     * How every window of this table pulls a node carrying a `TearOffKey` out into a window of
     * its own, or null where none can. Set by the platform's window manager; a window that
     * provides `LocalTearOffDrag` itself overrides it.
     */
    var tearOffDrag: dev.darkpyonix.composerust.runtime.TearOffDrag? by mutableStateOf(null)

    /** The theme the window drawn for the `Window` node [windowId] uses; node 0 is the application's. */
    fun themeFor(windowId: Int): Theme? =
        if (windowId == ROOT_ID) theme else windowThemes[windowId] ?: theme

    /** True when [windowId] has a theme of its own over the application's. */
    internal fun overridesTheme(windowId: Int): Boolean = windowThemes.containsKey(windowId)

    /** How many windows hold a theme override; zero once they are all gone. */
    internal val windowThemeCount: Int get() = windowThemes.size

    /**
     * The zoom level the application asked for the window [windowId], or null where it left
     * the level to the renderer. Node 0 is the single window of `SetWindow`.
     */
    fun zoomLevelFor(windowId: Int): Int? {
        if (windowId == ROOT_ID) return window?.zoomLevel
        val level = (nodes[windowId]?.props?.get(PropertyKind.WindowZoomLevel) as? PropertyValue.Integer)?.value
        return level?.toInt()?.coerceIn(-8, 8)
    }

    /**
     * Whether the window [windowId] asked for every whole-dp change of its size. Node 0 is
     * the single window of `SetWindow`, which asks through its settings; a `Window` node
     * asks through its `report_size` property.
     */
    fun reportSizeFor(windowId: Int): Boolean {
        if (windowId == ROOT_ID) return window?.reportSize == true
        return node(windowId)?.flag(PropertyKind.ReportSize, false) == true
    }

    /**
     * The `Window` node the node [nodeId] is drawn in, itself included, or null for a node
     * that sits in none (every node of a single window application).
     */
    fun windowOf(nodeId: Int): Int? {
        var current = nodeId
        var steps = nodes.size + 1
        while (current != ROOT_ID && steps-- > 0) {
            val node = nodes[current] ?: return null
            if (node.widget == WidgetKind.Window) return current
            current = node.parentId
        }
        return null
    }

    /** The `FocusWindow` commands applied since the last call, in order. */
    internal fun drainFocusRequests(): List<Int> {
        if (focusRequests.isEmpty()) return emptyList()
        val drained = focusRequests.toList()
        focusRequests.clear()
        return drained
    }

    /** Top-level nodes, in creation order until the Host parents them. */
    val roots: List<Int> get() = rootChildren

    fun node(id: Int): Node? = nodes[id]

    /**
     * Whether [id] is a node of the tree now. Asked for every event sent to the Host, so it
     * boxes nothing, and it is no snapshot read: a layout that reports its size must not be
     * laid out again for every node that comes or goes.
     */
    internal fun holds(id: Int): Boolean = nodeIds.contains(id)

    /** Events code editors queued while a batch was applied; drained after it commits. */
    internal fun drainEvents(): List<HostEvent> {
        val drained = ArrayList<HostEvent>()
        drainEvents(drained)
        return if (drained.isEmpty()) emptyList() else drained
    }

    /**
     * [drainEvents] into a list the caller keeps, so a batch that queued nothing allocates
     * nothing: every event the Renderer sends is a batch.
     */
    internal fun drainEvents(into: MutableList<HostEvent>) {
        applyWaitingCodeLists()
        // What is reported as where it ended up, the selection and the lines on screen, is
        // said once for the whole batch: several moves in it are one report.
        // By index over a kept list: collecting what an editor queued reports it and creates
        // or removes no node, so the list does not change under the walk.
        for (index in codeNodeList.indices) collectCode(codeNodeList[index], includeReports = true)
        if (outbox.isEmpty()) return
        for (index in outbox.indices) into.add(outbox[index])
        outbox.clear()
    }

    /** Errors collected while applying a batch; drained after the transaction commits. */
    internal fun drainErrors(): List<TableError> {
        val drained = ArrayList<TableError>()
        drainErrors(drained)
        return if (drained.isEmpty()) emptyList() else drained
    }

    /**
     * [drainErrors] into a list the caller keeps, so a batch without errors allocates
     * nothing: every event the Renderer sends is a batch.
     */
    internal fun drainErrors(into: MutableList<TableError>) {
        // Asked once the whole batch is in, because a batch may start an animation before
        // the record that gives it something to play on.
        animations.afterBatch(failAfterBatch)
        applyWaitingCodeLists()
        documentHistories.afterBatch()
        reportMissingThemeFonts()
        batchSerial++
        if (errors.isEmpty()) return
        for (index in errors.indices) into.add(errors[index])
        errors.clear()
    }

    /** The themes this batch brought, whose fonts are looked up once all of it is in. */
    private val themesToCheck = ArrayList<Theme>()

    /**
     * Says which fonts the batch's themes name that are not there. The roles that name one
     * are in the system font, which is easy to take for the right one. Asked after the batch,
     * because the font may be registered later in the same one, and said once for each font
     * however many roles name it.
     */
    private fun reportMissingThemeFonts() {
        if (themesToCheck.isEmpty()) return
        for (theme in themesToCheck) {
            for (id in theme.fonts) {
                if (id == 0 || assets.asset(id) is Asset.Font) continue
                reportOnce(
                    TableError.UNKNOWN_ASSET,
                    "font asset $id is not a registered font; the theme's roles that name it are in the system font",
                )
            }
        }
        themesToCheck.clear()
    }

    /** Kept, not written at the call, where capturing this table made one per batch. */
    private val failAfterBatch: (Int, String) -> Unit = { code, message -> fail(code, message) }

    /**
     * Throws the whole interpreted tree away.
     *
     * For a Renderer that is about to ask the Host to send all of it again: the Host
     * answers a resync by building the application from nothing, so the ids in that batch
     * start over and anything kept from before would collide with them.
     */
    fun clear() {
        // The windows go with the nodes, and a dialog open on one of them ends with a cancel.
        nodes.filterValues { it.widget == WidgetKind.Window }.keys.toList()
            .forEach(fileDialogs::windowRemoved)
        animations.clear()
        scrolls.clear()
        nodes.clear()
        // The documents outlive their editors: the Host shows them again from what it holds.
        for (node in codeNodeList) node.code?.let(documentHistories::remove)
        nodeIds.clear()
        codeNodes.clear()
        codeNodeList.clear()
        waitingCodeLists.clear()
        rootChildren.clear()
        errors.clear()
        outbox.clear()
        windowThemes.clear()
        themesToCheck.clear()
        focusRequests.clear()
        nativeHandles.clear()
        backNodes.clear()
        backRevision++
        assets.clear()
        // Emptied rather than forgotten: a window already drawing holds its line.
        messageLines.values.forEach(MessageQueue::clear)
        theme = null
        window = null
        materials = 0
        revision = 0
        focusClearRevision = 0
    }

    fun apply(mutation: Mutation) {
        when (mutation) {
            is Mutation.Create -> create(mutation)
            is Mutation.SetProp -> setProp(mutation)
            is Mutation.SetModifier -> setModifier(mutation)
            is Mutation.Insert -> insert(mutation.parentId, mutation.nodeId, mutation.index)
            is Mutation.Move -> insert(mutation.parentId, mutation.nodeId, mutation.index)
            is Mutation.Remove -> remove(mutation.nodeId)
            is Mutation.SetText -> setText(mutation)
            is Mutation.FormatText -> {
                val problem = formatTextProblem(mutation.op, mutation.value, mutation.paint)
                if (problem != null) {
                    fail(TableError.INVALID_RICH_TEXT, "FormatText for node ${mutation.nodeId}: $problem")
                } else {
                    queueRich(
                        mutation.nodeId,
                        "FormatText",
                        RichRequest.Format(mutation.op, mutation.value, mutation.paint),
                    )
                }
            }
            is Mutation.SetRichText -> {
                // A document that does not hold together is refused here, so the field
                // keeps its own text rather than showing half of one.
                val problem = RichTextModel.decode(mutation.text, mutation.characters, mutation.paragraphs)
                    .exceptionOrNull()
                if (problem != null) {
                    fail(TableError.INVALID_RICH_TEXT, "SetRichText for node ${mutation.nodeId}: ${problem.message}")
                } else {
                    queueRich(
                        mutation.nodeId,
                        "SetRichText",
                        RichRequest.Load(
                            mutation.text,
                            mutation.characters,
                            mutation.paragraphs,
                            mutation.selectionStart,
                            mutation.selectionEnd,
                        ),
                    )
                }
            }
            is Mutation.AppendText -> appendText(mutation)
            // One record changes the whole tree's appearance. `ComposeRustContent`
            // resolves it into tokens and rules, and Compose invalidates the readers.
            is Mutation.SetTheme -> {
                theme = mutation.theme
                themesToCheck += mutation.theme
                // The entries that were wrong are already out of the palette and the rest
                // of it applies. Each one is still said, so an application whose brand
                // colour did not arrive can find out why.
                mutation.theme.paletteProblems.forEach { problem ->
                    fail(TableError.INVALID_PALETTE, "theme palette: $problem")
                }
            }
            is Mutation.SetOverlayTokens -> overlayTokens = mutation.overlay
            // Read before there is a window to apply it to. The platform layer asks for
            // this out of the first batch and builds the window from it, so by the time
            // the batch is applied the window already looks the way it says. Keeping it
            // here as well is what lets a later rebuild change it.
            is Mutation.SetWindow -> {
                window = mutation.window
                assets.iconAsset = mutation.window.icon
            }
            // A theme for one window, and bringing one forward. The theme is kept with the
            // window's node and read by the scene drawn for it; the focus request waits for
            // the window manager, which owns the platform windows, and is acted on after
            // the batch.
            is Mutation.SetWindowTheme -> setWindowTheme(mutation)
            is Mutation.FocusWindow -> focusWindow(mutation)
            is Mutation.RequestFocus -> requestFocus(mutation)
            // The bytes are read here, once, and never again: what a frame carries is the
            // id. A kind this Renderer cannot read, or a release of something that was
            // never registered, is reported and the rest of the batch still applies.
            is Mutation.RegisterAsset ->
                assets.register(mutation.assetId, mutation.kind, mutation.bytes)?.let(errors::add)

            // A font that is part of the program is read where it is and never copied.
            is Mutation.RegisterStaticFont ->
                assets.registerStaticFont(mutation.assetId, mutation.address, mutation.length)?.let(errors::add)

            is Mutation.ReleaseAsset -> assets.release(mutation.assetId)?.let(errors::add)

            // A sentence to say, not a node to draw. It joins the line; how long it stays
            // and what happens to the one behind it is decided on this side. The line is
            // the window the Host named, or the main window when that one has closed.
            is Mutation.ShowMessage -> showMessage(mutation)

            // Outside the window altogether. The centre decides what the window's own state
            // says about it (whether it is active, whether permission has been asked) and
            // the platform shows it.
            is Mutation.PostNotification -> notifications.apply(mutation)
            is Mutation.WithdrawNotification -> notifications.withdraw(mutation.key)
            is Mutation.RequestNotificationPermission -> notifications.requestPermission()

            // Not a node either. A request on a window that is not there is answered as
            // unavailable, so the Host's one answer per request holds, and is reported too.
            is Mutation.ShowFileDialog -> showFileDialog(mutation)

            // Plain text for the platform clipboard. Nothing answers it, and where there is
            // no clipboard it does nothing.
            is Mutation.SetClipboardText -> clipboard.write(mutation.text)

            // A read is answered later, outside the batch, by one event with its number.
            is Mutation.ReadClipboard -> clipboardReads.request(mutation.request)

            // An operation on a file this side holds a handle for, answered later, outside the
            // batch, by one event with its number. Where nothing holds handles it is answered
            // as unavailable, which is still its one answer.
            is Mutation.FileCall -> fileCall(mutation)
            // Nothing answers a release, and a handle nobody holds is no error.
            is Mutation.ReleaseFileHandle -> fileCalls.release(mutation.handle)
            // Started now, while the value to write can still be read where the Host put it,
            // and answered later, outside the batch, by one event with its number.
            is Mutation.StorageCall -> storageCall(mutation)

            // Played on this side's frame clock until it ends. Whether the node has
            // somewhere to play it is asked once the whole batch is in.
            is Mutation.StartAnimation -> animations.start(mutation.animation)
            is Mutation.ControlAnimation -> animations.control(mutation)
            // A request against the editor's document, which the editor may refuse. What
            // it did is reported once the batch is applied.
            is Mutation.EditCode -> editCode(mutation)
            // Several edits as one, all of them or none, answered once whatever became of it.
            is Mutation.EditCodeGroup -> editCodeGroup(mutation)

            // The editor's selection and scroll are this side's, so these are requests
            // too: each is checked against the document and refused, with a protocol
            // error, where it names a place that is not in it.
            is Mutation.SetSelection -> codeNode(mutation.nodeId, "SetSelection")?.let { (node, code) ->
                code.hostSetSelection(
                    mutation.baseVersion,
                    mutation.anchorLine,
                    mutation.anchorColumn,
                    mutation.activeLine,
                    mutation.activeColumn,
                )
                collectCode(node)
            }
            is Mutation.RevealRange -> codeNode(mutation.nodeId, "RevealRange")?.let { (node, code) ->
                code.hostReveal(
                    mutation.baseVersion,
                    CodePosition(mutation.startLine, mutation.startColumn),
                    CodePosition(mutation.endLine, mutation.endColumn),
                    mutation.align,
                )
                collectCode(node)
            }
            // Every selection the Host asked for, the first the primary one. A list that is
            // not whole selections is reported here; the editor refuses one that names a
            // place the document does not have.
            is Mutation.SetSelections -> codeNode(mutation.nodeId, "SetSelections")?.let { (node, code) ->
                val bytes = mutation.selections
                if (bytes.isEmpty() || bytes.size % 16 != 0) {
                    fail(
                        TableError.INVALID_CODE_EDIT,
                        "SetSelections on node ${node.id}: ${bytes.size} bytes are not whole selections of 16",
                    )
                } else {
                    val values = IntArray(bytes.size / 4) { index ->
                        (bytes[index * 4].toInt() and 0xff) or
                            ((bytes[index * 4 + 1].toInt() and 0xff) shl 8) or
                            ((bytes[index * 4 + 2].toInt() and 0xff) shl 16) or
                            ((bytes[index * 4 + 3].toInt() and 0xff) shl 24)
                    }
                    code.hostSetSelections(mutation.baseVersion, values)
                    collectCode(node)
                }
            }
            // A snippet goes in as one edit and opens its tab stops; one that cannot be read,
            // or whose range the reader has typed over, is reported and dropped.
            is Mutation.InsertSnippet -> codeNode(mutation.nodeId, "InsertSnippet")?.let { (node, code) ->
                code.hostInsertSnippet(
                    mutation.baseVersion,
                    mutation.startLine,
                    mutation.startColumn,
                    mutation.endLine,
                    mutation.endColumn,
                    mutation.snippet,
                )
                collectCode(node)
            }
            is Mutation.SetFolded -> codeNode(mutation.nodeId, "SetFolded")?.let { (node, code) ->
                code.hostSetFolded(mutation.startLine, mutation.collapsed)
                collectCode(node)
            }
            // The offset waits in the model for the surface, which owns the scroll position
            // and knows how far the document lets it go.
            is Mutation.SetScrollOffset -> codeNode(mutation.nodeId, "SetScrollOffset")?.let { (node, code) ->
                code.hostScrollTo(mutation.offsetPx)
                collectCode(node)
            }
            // A question, answered exactly once: by the editor where it can find the
            // position, and here, with nothing on screen, where there is no editor to ask.
            is Mutation.QueryPositionRect -> {
                val found = codeNode(mutation.nodeId, "QueryPositionRect")
                if (found == null) {
                    outbox += HostEvent.PositionRect(mutation.nodeId, 0L, mutation.request, false, 0f, 0f, 0f, 0f)
                } else {
                    val (node, code) = found
                    code.hostQueryPosition(mutation.request, mutation.line, mutation.column)
                    collectCode(node)
                }
            }

            // Requests too: the scroll position is this side's. Each is checked here and
            // waits on the node for the container, which keeps it in range, may animate it,
            // and drops it while the user is scrolling.
            is Mutation.ScrollTo -> scrollTo(mutation)
            is Mutation.ScrollIntoView -> scrollIntoView(mutation)

            // A platform view the Host made, and focus moving into it or out. Checked here;
            // the view itself is put into the window where the node is drawn.
            is Mutation.AttachNativeView -> attachNativeView(mutation)
            is Mutation.FocusNativeView -> focusNativeView(mutation)

            // A command to a media player. Checked here and queued on the node; the player
            // carries it out where the node is drawn, in the order the commands came.
            is Mutation.MediaAction -> mediaAction(mutation)
            // Commands for a page. Each goes to the node's view when it has one and waits for
            // it otherwise. Content sent as an asset is read here, while the asset is still
            // registered: the Host releases it once the batch is applied.
            is Mutation.WebViewAction -> webViewAction(mutation)
            is Mutation.WebPostMessage -> webPostMessage(mutation)
            is Mutation.WebEvaluateJavascript -> webEvaluateJavascript(mutation)
            is Mutation.WebAnswerResource -> webAnswerResource(mutation)
            is Mutation.WebFailResource -> webNode(mutation.nodeId, "WebFailResource")?.let { node ->
                val id = mutation.requestId.toLong() and 0xFFFF_FFFFL
                node.webView?.fail(id)
            }
        }
    }

    private fun mediaAction(mutation: Mutation.MediaAction) {
        val node = nodes[mutation.nodeId] ?: run {
            fail(TableError.UNKNOWN_NODE, "MediaAction for unknown node ${mutation.nodeId}")
            return
        }
        if (node.widget != WidgetKind.VideoPlayer && node.widget != WidgetKind.AudioPlayer) {
            fail(
                TableError.INVALID_MEDIA_COMMAND,
                "MediaAction ${mutation.op} on ${node.widget} ${node.id}, which plays nothing",
            )
            return
        }
        node.mediaCommands.addLast(mutation)
        node.mediaCommandRevision += 1
    }

    /** The `WebView` a web command names, or null after reporting that it names none. */
    private fun webNode(nodeId: Int, command: String): Node? {
        val node = nodes[nodeId] ?: run {
            fail(TableError.UNKNOWN_NODE, "$command for unknown node $nodeId")
            return null
        }
        if (node.widget != WidgetKind.WebView) {
            fail(TableError.INVALID_WEB_COMMAND, "$command on ${node.widget} node $nodeId, which is not a WebView")
            return null
        }
        return node
    }

    /** Runs [command] on the node's view now, or once it has one. */
    private fun toWebView(node: Node, command: (WebViewNode) -> Unit) {
        val view = node.webView
        if (view != null) {
            command(view)
            return
        }
        if (node.webPending.size >= MAX_PENDING_WEB_COMMANDS) {
            log("web view ${node.id} is not drawn and holds $MAX_PENDING_WEB_COMMANDS commands already; one is dropped")
            return
        }
        node.webPending += command
    }

    /**
     * The bytes of the `Bytes` asset [assetId], or null after reporting why there are none.
     */
    private fun webAssetBytes(assetId: Int, command: String, nodeId: Int): ByteArray? {
        val asset = assets.asset(assetId)
        if (asset !is Asset.Bytes) {
            fail(
                TableError.INVALID_WEB_COMMAND,
                if (asset == null) {
                    "$command on node $nodeId names asset $assetId, which is not registered"
                } else {
                    "$command on node $nodeId names asset $assetId, which is not a Bytes asset"
                },
            )
            return null
        }
        return asset.bytes
    }

    /** The text of the `Bytes` asset [assetId] as UTF-8, or null after reporting why it is not. */
    private fun webAssetText(assetId: Int, command: String, nodeId: Int): String? {
        val bytes = webAssetBytes(assetId, command, nodeId) ?: return null
        return try {
            bytes.decodeToString(throwOnInvalidSequence = true)
        } catch (error: Exception) {
            fail(TableError.INVALID_WEB_COMMAND, "$command on node $nodeId: asset $assetId is not UTF-8")
            null
        }
    }

    private fun webViewAction(mutation: Mutation.WebViewAction) {
        val node = webNode(mutation.nodeId, "WebViewAction") ?: return
        val command: (WebViewNode) -> Unit = when (mutation.op) {
            WebViewWire.OP_RELOAD -> ({ view -> view.reload() })
            WebViewWire.OP_STOP -> ({ view -> view.stop() })
            WebViewWire.OP_GO_BACK -> ({ view -> view.goBack() })
            WebViewWire.OP_GO_FORWARD -> ({ view -> view.goForward() })
            WebViewWire.OP_SET_ZOOM -> {
                val factor = mutation.value
                if (!factor.isFinite() || factor <= 0f) {
                    fail(
                        TableError.INVALID_WEB_COMMAND,
                        "WebViewAction on node ${node.id}: zoom $factor is not a positive factor",
                    )
                    return
                }
                val zoom = factor.toDouble()
                ({ view -> view.setZoom(zoom) })
            }
            else -> {
                fail(
                    TableError.INVALID_WEB_COMMAND,
                    "WebViewAction on node ${node.id}: op ${mutation.op.toLong() and 0xFFFF_FFFFL} is not " +
                        "reload (0), stop (1), go back (2), go forward (3) or set zoom (4)",
                )
                return
            }
        }
        toWebView(node, command)
    }

    private fun webPostMessage(mutation: Mutation.WebPostMessage) {
        val node = webNode(mutation.nodeId, "WebPostMessage") ?: return
        mutation.malformed?.let { problem ->
            fail(TableError.INVALID_WEB_COMMAND, "node ${node.id}: $problem")
            return
        }
        val json = mutation.assetId?.let { webAssetText(it, "WebPostMessage", node.id) ?: return } ?: mutation.json
        toWebView(node) { view -> view.postMessage(json) }
    }

    private fun webEvaluateJavascript(mutation: Mutation.WebEvaluateJavascript) {
        val node = webNode(mutation.nodeId, "WebEvaluateJavascript") ?: return
        val requestId = mutation.requestId.toLong() and 0xFFFF_FFFFL
        val problem = mutation.malformed
        val script = if (problem != null) {
            fail(TableError.INVALID_WEB_COMMAND, "node ${node.id}: $problem")
            null
        } else {
            mutation.assetId?.let { webAssetText(it, "WebEvaluateJavascript", node.id) } ?: mutation.script.takeIf { mutation.assetId == null }
        }
        if (script == null) {
            // The Host waits for one result per request, so a script that was never run
            // still ends, as an error.
            toWebView(node) { view ->
                view.evaluate(requestId, FAILED_SCRIPT)
            }
            return
        }
        toWebView(node) { view -> view.evaluate(requestId, script) }
    }

    private fun webAnswerResource(mutation: Mutation.WebAnswerResource) {
        val node = webNode(mutation.nodeId, "WebAnswerResource") ?: return
        val requestId = mutation.requestId.toLong() and 0xFFFF_FFFFL
        mutation.malformed?.let { problem ->
            fail(TableError.INVALID_WEB_COMMAND, "node ${node.id}: $problem")
            // The request still ends, as a network error.
            node.webView?.fail(requestId)
            return
        }
        val body = if ((mutation.flags and WebViewWire.ANSWER_ASSET) != 0) {
            webAssetBytes(mutation.assetId, "WebAnswerResource", node.id)?.copyOf() ?: run {
                node.webView?.fail(requestId)
                return
            }
        } else {
            mutation.body
        }
        var mime = mutation.mime
        var pairs = mutation.headers
        if ((mutation.flags and WebViewWire.ANSWER_HEAD_ASSET) != 0) {
            // The MIME type, a zero byte, then the header pairs, as the record would hold them.
            val text = webAssetText(mutation.headAssetId, "WebAnswerResource", node.id)
            val split = text?.indexOf('\u0000') ?: -1
            val rest = if (split >= 0) text!!.substring(split + 1) else null
            if (rest == null || (rest.isNotEmpty() && (!rest.endsWith('\u0000') || rest.count { it == '\u0000' } % 2 != 0))) {
                if (text != null) {
                    fail(
                        TableError.INVALID_WEB_COMMAND,
                        "WebAnswerResource on node ${node.id}: asset ${mutation.headAssetId} is not a MIME type and header pairs",
                    )
                }
                node.webView?.fail(requestId)
                return
            }
            mime = text!!.substring(0, split)
            pairs = rest
        }
        val headers = webHeaders(pairs)
        // A request only exists while the view does, so an answer with no view is for one
        // that already ended, and is dropped like any late answer.
        node.webView?.answer(requestId, mutation.status, mime, headers, body)
    }

    /** The `NativeView` a command names, or null after reporting that it names none. */
    private fun nativeViewNode(nodeId: Int, command: String, webViewToo: Boolean = false): Node? {
        val node = nodes[nodeId] ?: run {
            fail(TableError.UNKNOWN_NODE, "$command for unknown node $nodeId")
            return null
        }
        if (node.widget != WidgetKind.NativeView && !(webViewToo && node.widget == WidgetKind.WebView)) {
            fail(TableError.NOT_NATIVE_VIEW, "$command on ${node.widget}, which holds no platform view")
            return null
        }
        if (!dev.darkpyonix.composerust.foundation.NativeViewPlatform.available) {
            fail(
                TableError.NATIVE_VIEW_UNSUPPORTED,
                "$command on node $nodeId: this renderer's windows have no place for a platform view",
            )
            return null
        }
        return node
    }

    private fun attachNativeView(mutation: Mutation.AttachNativeView) {
        val node = nativeViewNode(mutation.nodeId, "AttachNativeView") ?: return
        val handle = mutation.handle
        if (handle != 0L) {
            val holder = nativeHandles[handle]
            if (holder != null && holder != node.id) {
                fail(
                    TableError.NATIVE_VIEW_REJECTED,
                    "AttachNativeView on node ${node.id}: handle 0x${handle.toULong().toString(16)} is already " +
                        "attached to node $holder",
                )
                return
            }
        }
        if (node.nativeHandle != 0L) nativeHandles.remove(node.nativeHandle)
        node.nativeHandle = handle
        if (handle != 0L) nativeHandles[handle] = node.id
    }

    private fun focusNativeView(mutation: Mutation.FocusNativeView) {
        // A `WebView` takes focus through the same command: its view is in a platform view slot.
        val node = nativeViewNode(mutation.nodeId, "FocusNativeView", webViewToo = true) ?: return
        revision += 1
        node.nativeFocusRequest = NativeFocusRequest(mutation.focus, revision)
    }

    /** The window would not take the node's view: the node holds none. */
    internal fun forgetNativeHandle(nodeId: Int) {
        val node = nodes[nodeId] ?: return
        if (node.nativeHandle != 0L) nativeHandles.remove(node.nativeHandle)
        node.nativeHandle = 0L
    }

    private fun windowNode(nodeId: Int, command: String): Node? {
        val node = nodes[nodeId] ?: run {
            fail(TableError.UNKNOWN_NODE, "$command for unknown node $nodeId")
            return null
        }
        if (node.widget != WidgetKind.Window) {
            fail(TableError.UNSUPPORTED_PROPERTY, "$command on ${node.widget}")
            return null
        }
        return node
    }

    private fun setWindowTheme(mutation: Mutation.SetWindowTheme) {
        windowNode(mutation.nodeId, "SetWindowTheme") ?: return
        windowThemes[mutation.nodeId] = mutation.theme
        themesToCheck += mutation.theme
        mutation.theme.paletteProblems.forEach { problem ->
            fail(TableError.INVALID_PALETTE, "window ${mutation.nodeId} theme palette: $problem")
        }
    }

    private fun focusWindow(mutation: Mutation.FocusWindow) {
        windowNode(mutation.nodeId, "FocusWindow") ?: return
        focusRequests += mutation.nodeId
    }

    private fun showFileDialog(mutation: Mutation.ShowFileDialog) {
        val windowKnown = mutation.window == ROOT_ID ||
            nodes[mutation.window]?.widget == WidgetKind.Window
        when (fileDialogs.request(mutation, windowKnown)) {
            dev.darkpyonix.composerust.ui.platform.FileDialogCenter.Accepted.Accepted -> Unit
            dev.darkpyonix.composerust.ui.platform.FileDialogCenter.Accepted.Duplicate -> fail(
                TableError.DUPLICATE_FILE_DIALOG,
                "ShowFileDialog request ${mutation.request} is already waiting for its answer",
            )
            dev.darkpyonix.composerust.ui.platform.FileDialogCenter.Accepted.UnknownWindow -> fail(
                TableError.UNKNOWN_NODE,
                "ShowFileDialog for unknown window ${mutation.window}",
            )
        }
    }

    private fun fileCall(mutation: Mutation.FileCall) {
        if (fileCalls.request(mutation) == dev.darkpyonix.composerust.ui.platform.FileCallCenter.Accepted.Duplicate) {
            fail(
                TableError.DUPLICATE_FILE_CALL,
                "FileCall request ${mutation.request} is already waiting for its answer",
            )
        }
    }

    private fun storageCall(mutation: Mutation.StorageCall) {
        when (storage.request(mutation)) {
            dev.darkpyonix.composerust.ui.platform.StorageCenter.Accepted.Accepted -> Unit
            dev.darkpyonix.composerust.ui.platform.StorageCenter.Accepted.Duplicate -> fail(
                TableError.DUPLICATE_IO_REQUEST,
                "StorageCall request ${mutation.request} is already waiting for its answer",
            )
        }
    }

    private fun requestFocus(mutation: Mutation.RequestFocus) {
        if (mutation.nodeId == ROOT_ID) {
            revision += 1
            focusClearRevision = revision
            return
        }
        if (!requestNodeFocus(mutation.nodeId)) {
            fail(TableError.UNKNOWN_NODE, "RequestFocus for unknown node ${mutation.nodeId}")
        }
    }

    /**
     * Asks for keyboard focus to move to the node [nodeId] names, and says whether there is
     * such a node.
     *
     * A `RequestFocus` from the Host and the focus action of the accessibility tree both end
     * here, so a screen reader moves focus the way the application does: the node's own
     * composable sees the new revision and calls its focus requester.
     */
    internal fun requestNodeFocus(nodeId: Int): Boolean {
        val node = nodes[nodeId] ?: return false
        revision += 1
        node.focusRequestRevision = revision
        if (node.widget != WidgetKind.NativeView) sceneFocusRevision = revision
        return true
    }

    /** The scroll container a command names, or null after reporting that it names none. */
    private fun scrollNode(nodeId: Int, command: String): Pair<Node, ScrollPort>? {
        val node = nodes[nodeId] ?: run {
            fail(TableError.UNKNOWN_NODE, "$command for unknown node $nodeId")
            return null
        }
        val port = node.scroll ?: run {
            fail(TableError.NOT_SCROLLABLE, "$command on ${node.widget}, which does not scroll")
            return null
        }
        return node to port
    }

    private fun scrollTo(mutation: Mutation.ScrollTo) {
        val (node, port) = scrollNode(mutation.nodeId, "ScrollTo") ?: return
        val invalid = { why: String ->
            fail(TableError.INVALID_SCROLL, "ScrollTo on node ${node.id}: $why")
        }
        if (mutation.flags and ScrollWire.TO_KNOWN.inv() != 0) {
            return invalid("flag bits this renderer does not know: 0x${(mutation.flags and ScrollWire.TO_KNOWN.inv()).toString(16)}")
        }
        val hasX = mutation.flags and ScrollWire.TO_X != 0
        val hasY = mutation.flags and ScrollWire.TO_Y != 0
        if (!hasX && !hasY) return invalid("it names neither axis")
        if (!mutation.xPx.isFinite() || !mutation.yPx.isFinite()) {
            return invalid("an offset of (${mutation.xPx}, ${mutation.yPx}) is not a distance")
        }
        if (mutation.item != 0 && node.widget !in LAZY_CONTAINERS) {
            return invalid("item ${mutation.item.toUInt()} on ${node.widget}, which has no items")
        }
        port.beforeRequest(batchSerial)
        port.request(
            ScrollRequest.To(
                // Unsigned on the wire. An index past what an Int holds is past any list.
                item = if (mutation.item < 0) Int.MAX_VALUE else mutation.item,
                x = if (hasX) mutation.xPx else null,
                y = if (hasY) mutation.yPx else null,
                animate = mutation.flags and ScrollWire.TO_ANIMATE != 0,
            ),
        )
    }

    private fun scrollIntoView(mutation: Mutation.ScrollIntoView) {
        val (node, port) = scrollNode(mutation.nodeId, "ScrollIntoView") ?: return
        val invalid = { why: String ->
            fail(TableError.INVALID_SCROLL, "ScrollIntoView on node ${node.id}: $why")
        }
        if (mutation.flags and ScrollWire.INTO_VIEW_ANIMATE.inv() != 0) {
            return invalid("flag bits this renderer does not know: 0x${(mutation.flags and ScrollWire.INTO_VIEW_ANIMATE.inv()).toString(16)}")
        }
        for (align in intArrayOf(mutation.alignX, mutation.alignY)) {
            if (align !in ScrollWire.ALIGN_KEEP..ScrollWire.ALIGN_NEAREST) return invalid("unknown alignment $align")
        }
        val numbers = doubleArrayOf(mutation.rectXPx, mutation.rectYPx, mutation.rectWidthPx, mutation.rectHeightPx)
        if (numbers.any { !it.isFinite() }) return invalid("a rectangle of ${numbers.joinToString()} is not a place")
        if (mutation.rectWidthPx < 0.0 || mutation.rectHeightPx < 0.0) {
            return invalid("a rectangle ${mutation.rectWidthPx} by ${mutation.rectHeightPx} has a negative size")
        }
        val lazy = node.widget in LAZY_CONTAINERS
        var target = mutation.target
        when (mutation.targetKind) {
            ScrollWire.TARGET_CONTENT -> {
                if (lazy) return invalid("${node.widget} has no content coordinates; name an item")
                if (target != 0) return invalid("a content rectangle names no target, but $target was sent")
            }
            ScrollWire.TARGET_NODE -> {
                if (target == node.id || !nodes.containsKey(target) || !isDescendant(target, node.id)) {
                    return invalid("node $target is not inside the container")
                }
            }
            ScrollWire.TARGET_ITEM -> {
                if (!lazy) return invalid("item ${target.toUInt()} on ${node.widget}, which has no items")
                if (target < 0) target = Int.MAX_VALUE
            }
            else -> return invalid("unknown target kind ${mutation.targetKind}")
        }
        port.beforeRequest(batchSerial)
        port.request(
            ScrollRequest.IntoView(
                targetKind = mutation.targetKind,
                target = target,
                alignX = mutation.alignX,
                alignY = mutation.alignY,
                animate = mutation.flags and ScrollWire.INTO_VIEW_ANIMATE != 0,
                x = mutation.rectXPx,
                y = mutation.rectYPx,
                width = mutation.rectWidthPx,
                height = mutation.rectHeightPx,
            ),
        )
    }

    /**
     * The rich text field a command names, or null after reporting that it names none: no
     * such node, not a text field, or a text field that did not turn `RichText` on.
     */
    private fun richNode(nodeId: Int, command: String): Node? {
        val node = nodes[nodeId] ?: run {
            fail(TableError.UNKNOWN_NODE, "$command for unknown node $nodeId")
            return null
        }
        if (node.widget != WidgetKind.TextField || !node.rich) {
            fail(TableError.UNSUPPORTED_PROPERTY, "$command on ${node.widget} without RichText")
            return null
        }
        return node
    }

    /**
     * Keeps [request] waiting on the rich text field [nodeId]. Where the field already
     * holds [MAX_PENDING_RICH_BYTES] of them the request is dropped, and the first one
     * dropped since the field last took its requests is said to [log]. The ones after it are
     * dropped without a line each, so a Host that floods a field does not flood the log.
     */
    private fun queueRich(nodeId: Int, command: String, request: RichRequest) {
        val node = richNode(nodeId, command) ?: return
        if (node.queueRich(request) || node.droppedRich != 1) return
        log(
            "compose-rust: dropped $command for node $nodeId. Its field already keeps " +
                "${node.pendingRichBytes} bytes of rich text requests waiting and the most is " +
                "$MAX_PENDING_RICH_BYTES. Requests are dropped until the field takes them.",
        )
    }

    /** The code editor a command names, or null after reporting that it names none. */
    private fun codeNode(nodeId: Int, command: String): Pair<Node, CodeEditorModel>? {
        val node = nodes[nodeId] ?: run {
            fail(TableError.UNKNOWN_NODE, "$command for unknown node $nodeId")
            return null
        }
        val code = node.code ?: run {
            fail(TableError.UNSUPPORTED_PROPERTY, "$command on ${node.widget}")
            return null
        }
        applyWaitingCodeLists(node)
        return node to code
    }

    private fun editCode(mutation: Mutation.EditCode) {
        val node = nodes[mutation.nodeId] ?: return fail(
            TableError.UNKNOWN_NODE,
            "EditCode for unknown node ${mutation.nodeId}",
        )
        val code = node.code ?: return fail(
            TableError.UNSUPPORTED_PROPERTY,
            "EditCode on ${node.widget}",
        )
        applyWaitingCodeLists(node)
        code.hostEdit(
            mutation.requestId,
            mutation.baseVersion,
            mutation.startLine,
            mutation.startColumn,
            mutation.endLine,
            mutation.endColumn,
            mutation.text,
        )
        collectCode(node)
    }

    /**
     * Hands a grouped edit to its editor, which answers it exactly once.
     *
     * A record the decoder could not read arrives marked as such, ahead of the protocol
     * error the decoder raises for it, so that the editor still answers it; nothing more is
     * reported for it here. Edits that cannot be read are reported, and answered the same
     * way. Edits that can be read but make no sense are the editor's to answer, and are no
     * protocol error.
     */
    private fun editCodeGroup(mutation: Mutation.EditCodeGroup) {
        if (mutation.malformed != null) {
            val node = nodes[mutation.nodeId] ?: return
            val code = node.code ?: return
            applyWaitingCodeLists(node)
            code.hostEditGroupUnreadable(mutation.requestId, mutation.baseVersion, null)
            collectCode(node)
            return
        }
        val (node, code) = codeNode(mutation.nodeId, "EditCodeGroup") ?: return
        var unreadable: String? = null
        val edits = CodeEditorRecords.decodeEditGroup(mutation.edits) { message -> unreadable = message }
        if (edits == null) {
            code.hostEditGroupUnreadable(
                mutation.requestId,
                mutation.baseVersion,
                unreadable ?: "a grouped edit could not be read",
            )
        } else {
            code.hostEditGroup(mutation.requestId, mutation.baseVersion, edits)
        }
        collectCode(node)
    }

    /**
     * Hands a code editor what the Host just set on it. The text is compared with the
     * document rather than applied. The lists that name lines of the document wait in
     * [waitingCodeLists].
     */
    private fun feedCode(node: Node, kind: PropertyKind, value: PropertyValue) {
        val code = node.code ?: return
        when (kind) {
            PropertyKind.Text -> documentHistories.setText(code, (value as? PropertyValue.Text)?.value ?: "")
            // An empty name is no name.
            PropertyKind.DocumentKey ->
                documentHistories.setKey(code, (value as? PropertyValue.Text)?.value?.takeIf { it.isNotEmpty() })
            PropertyKind.Decorations,
            PropertyKind.SyntaxSpans,
            PropertyKind.Folds,
            PropertyKind.GutterDecorations,
            PropertyKind.ViewZones,
            -> {
                val list = CodeList(node, kind)
                // Set twice in one batch, the last one counts, and it is read once.
                if (list !in waitingCodeLists) waitingCodeLists += list
                return
            }
            // Read where the editor is drawn, which knows how wide it is. Here a rule that is
            // not one is said once, when it arrives.
            PropertyKind.WordWrap -> {
                val raw = (value as? PropertyValue.Integer)?.value
                if (raw != null && raw != 0L && wordWrapRule(raw) == null) {
                    fail(TableError.INVALID_CODE_EDIT, "word wrap on node ${node.id}: $raw is not a rule")
                }
                return
            }
            // Read where the editor is drawn. Here it is only checked, so that a record
            // that cannot be read is said once, when it arrives.
            PropertyKind.CodeEditorColors -> {
                (value as? PropertyValue.Bytes)?.value?.let { bytes ->
                    val records = CodeEditorRecords.decodeCodeEditorColors(bytes) { message ->
                        fail(TableError.INVALID_CODE_EDIT, "colours on node ${node.id}: $message")
                    }
                    if (records.size > 1) {
                        fail(
                            TableError.INVALID_CODE_EDIT,
                            "colours on node ${node.id}: ${records.size} records where an editor has one",
                        )
                    }
                }
                return
            }
            // Read where the editor is drawn. Here padding that is not two lengths of zero or
            // more is said once, when it arrives, and the editor is drawn without it.
            PropertyKind.ContentPaddingDp -> {
                (value as? PropertyValue.Bytes)?.value?.let { bytes ->
                    if (contentPaddingDp(bytes) == null) {
                        fail(
                            TableError.INVALID_CODE_EDIT,
                            "content padding on node ${node.id}: ${bytes.size} bytes that are not " +
                                "two lengths of zero or more, top then bottom",
                        )
                    }
                }
                return
            }
            // Whether there is anyone to tell. The model reports only what is heard, and
            // the next frame's drain carries what a new listener has yet to hear.
            PropertyKind.OnCodeMetrics -> {
                code.hearsLineHeight = value is PropertyValue.Integer
                return
            }
            PropertyKind.OnCodeScrolled -> {
                code.hearsScroll = value is PropertyValue.Integer
                return
            }
            PropertyKind.OnCaretRect -> {
                code.hearsCaretRect = value is PropertyValue.Integer
                return
            }
            else -> return
        }
        collectCode(node)
    }

    /** A list of a code editor's that names lines of its document. */
    private data class CodeList(val node: Node, val kind: PropertyKind)

    /**
     * The lists this batch set, not yet given to their editors. A batch says an editor's text,
     * its document's name and its lists in any order, and a text or a name that comes after a
     * list opens a document, which has no lists. So a list is read once the batch is in, or
     * when a command comes for its editor, which acts on what was set before it.
     */
    private val waitingCodeLists = ArrayList<CodeList>()

    /** Gives the editor of [only], or every editor, the lists that wait for it. */
    internal fun applyWaitingCodeLists(only: Node? = null) {
        if (waitingCodeLists.isEmpty()) return
        val lists = waitingCodeLists.filter { only == null || it.node === only }
        waitingCodeLists.removeAll(lists)
        for (list in lists) if (!list.node.removed) applyCodeList(list.node, list.kind)
    }

    /** Reads the list [kind] of [node] record by record: a bad record costs that record and nothing else. */
    private fun applyCodeList(node: Node, kind: PropertyKind) {
        val code = node.code ?: return
        val value = node.props[kind]
        when (kind) {
            PropertyKind.Decorations -> code.setDecorations(
                (value as? PropertyValue.Bytes)?.value?.let { bytes ->
                    CodeEditorRecords.decodeDecorations(bytes) { message ->
                        fail(TableError.INVALID_CODE_EDIT, "decorations on node ${node.id}: $message")
                    }
                } ?: emptyList(),
            )
            PropertyKind.SyntaxSpans -> code.setSyntaxSpans(
                (value as? PropertyValue.Bytes)?.value?.let { bytes ->
                    CodeEditorRecords.decodeSyntaxSpans(bytes) { message ->
                        fail(TableError.INVALID_CODE_EDIT, "syntax spans on node ${node.id}: $message")
                    }
                } ?: emptyList(),
            )
            PropertyKind.Folds -> code.setFolds(
                (value as? PropertyValue.Bytes)?.value?.let { bytes ->
                    CodeEditorRecords.decodeFolds(bytes) { message ->
                        fail(TableError.INVALID_CODE_EDIT, "folds on node ${node.id}: $message")
                    }
                } ?: emptyList(),
            )
            PropertyKind.GutterDecorations -> code.setGutterDecorations(
                (value as? PropertyValue.Bytes)?.value?.let { bytes ->
                    CodeEditorRecords.decodeGutterDecorations(bytes) { message ->
                        fail(TableError.INVALID_CODE_EDIT, "gutter decorations on node ${node.id}: $message")
                    }
                } ?: emptyList(),
            )
            PropertyKind.ViewZones -> code.setViewZones(
                (value as? PropertyValue.Bytes)?.value?.let { bytes ->
                    CodeEditorRecords.decodeViewZones(bytes) { message ->
                        fail(TableError.INVALID_CODE_EDIT, "view zones on node ${node.id}: $message")
                    }
                } ?: emptyList(),
            )
            else -> return
        }
        collectCode(node)
    }

    private fun collectCode(node: Node, includeReports: Boolean = false) {
        val code = node.code ?: return
        val outputs = code.drainOutput(includeReports)
        // An editor nobody touched has nothing to say, and the batch costs it nothing: the
        // error callback below captures the node, so it is an object, made only when needed.
        if (outputs.isEmpty()) return
        val events = node.codeEvents(outputs) { message ->
            fail(TableError.INVALID_CODE_EDIT, "code editor ${node.id}: $message")
        }
        if (events.isEmpty()) return
        outbox += scrolls.paired(node.scroll, events)
    }

    private fun create(mutation: Mutation.Create) {
        if (nodes.containsKey(mutation.nodeId)) {
            fail(TableError.DUPLICATE_NODE, "node ${mutation.nodeId} already exists")
            return
        }
        val created = Node(mutation.nodeId, mutation.widget)
        nodes[mutation.nodeId] = created
        nodeIds.add(mutation.nodeId)
        if (created.code != null) {
            codeNodes[mutation.nodeId] = created
            codeNodeList.add(created)
        }
        // A node the Host never inserts stays a root. The Host has no mutation that attaches
        // the application root, so the first created node is what the Renderer draws.
        // There is no mutation that attaches a root, so roots are inferred here.
        rootChildren.add(mutation.nodeId)
    }

    private fun setProp(mutation: Mutation.SetProp) {
        val node = nodes[mutation.nodeId] ?: return fail(
            TableError.UNKNOWN_NODE,
            "SetProp for unknown node ${mutation.nodeId}",
        )
        if (!supportsProperty(node.widget, mutation.property)) {
            // An out-of-schema property is reported and skipped, never applied.
            fail(
                TableError.UNSUPPORTED_PROPERTY,
                "${node.widget} does not support ${mutation.property}",
            )
            return
        }
        if (mutation.property == PropertyKind.CollapseBelow) {
            val width = (mutation.value as? PropertyValue.Float)?.value
            if (width != null && (!width.isFinite() || width < 0f)) {
                // Not a width at all. The split pane is drawn as if it had none, so a bad
                // value cannot leave it stacked or unstacked by accident.
                fail(
                    TableError.UNSUPPORTED_PROPERTY,
                    "a split pane stacks below a width of zero or more dp, and node " +
                        "${node.id} was given $width; it keeps its size class's own line",
                )
                node.props.remove(mutation.property)
                return
            }
        }
        if (mutation.property == PropertyKind.ContentScale) {
            val tag = (mutation.value as? PropertyValue.Integer)?.value
            if (tag != null && tag != 0L && tag !in 1L..ContentScale.entries.size.toLong()) {
                // A scale this renderer does not know is a newer or a broken Host. The
                // picture is drawn the way one that never chose is, whole and in its own
                // proportions, rather than guessed at.
                fail(
                    TableError.UNSUPPORTED_PROPERTY,
                    "image ${node.id} was given content scale $tag, which is not Fit (1), " +
                        "Crop (2) or FillBounds (3); it is drawn as Fit",
                )
                node.props.remove(mutation.property)
                return
            }
        }
        if (mutation.property == PropertyKind.ImagePlayback) {
            val tag = (mutation.value as? PropertyValue.Integer)?.value
            if (tag != null && tag !in 0L..2L) {
                // A way of playing this renderer does not know is a newer or a broken Host.
                // The picture plays as one that never chose does.
                fail(
                    TableError.UNSUPPORTED_PROPERTY,
                    "image ${node.id} was given playback $tag, which is not Auto (0), " +
                        "Paused (1) or Once (2); it plays as Auto",
                )
                node.props.remove(mutation.property)
                return
            }
        }
        if (mutation.property == PropertyKind.SheetDetents) {
            val bits = (mutation.value as? PropertyValue.Integer)?.value
            if (bits != null && bits and SHEET_DETENT_MASK.toLong().inv() != 0L) {
                // A resting height this renderer has no meaning for is a newer or a broken
                // Host. Resting at some of what was asked would put the sheet at a height
                // nobody chose, so the sheet keeps the design system's one height.
                fail(
                    TableError.UNSUPPORTED_PROPERTY,
                    "sheet ${node.id} was given resting heights $bits, which sets bits other than " +
                        "Medium (1) and Large (2); it keeps the design system's height",
                )
                node.props.remove(mutation.property)
                return
            }
        }
        if (mutation.property == PropertyKind.TextAlign) {
            val tag = (mutation.value as? PropertyValue.Integer)?.value
            if (tag != null && tag != 0L && tag !in 1L..TextAlign.entries.size.toLong()) {
                // A tag this side has no alignment for. Guessing one would put the text on
                // a side nobody asked for, so it is dropped and the text takes its default.
                fail(
                    TableError.UNSUPPORTED_PROPERTY,
                    "node ${node.id} was given text alignment tag $tag, which is not one of " +
                        "${TextAlign.entries.joinToString()} (1 to ${TextAlign.entries.size}); " +
                        "the text takes its default alignment",
                )
                node.props.remove(mutation.property)
                return
            }
        }
        webPropertyProblem(mutation.property, mutation.value)?.let { problem ->
            // A list that cannot be read or a folder that is not one: the view is made as
            // if the property had not been sent, which opens nothing it was not asked to.
            fail(TableError.UNSUPPORTED_PROPERTY, "web view ${node.id} was given $problem; it is ignored")
            node.props.remove(mutation.property)
            return
        }
        if (mutation.value is PropertyValue.None) {
            node.props.remove(mutation.property)
        } else {
            node.props[mutation.property] = mutation.value
        }
        if (node.code != null) feedCode(node, mutation.property, mutation.value)
        if (mutation.property == PropertyKind.MediaUrl || mutation.property == PropertyKind.MediaAsset) {
            // One source or the other. Both is a player the Host has not decided about, and
            // guessing one would play something nobody chose, so neither is kept.
            if (node.props.containsKey(PropertyKind.MediaUrl) && node.props.containsKey(PropertyKind.MediaAsset)) {
                fail(
                    TableError.INVALID_MEDIA_COMMAND,
                    "${node.widget} ${node.id} was given a URL and an asset both; it plays neither",
                )
                node.props.remove(PropertyKind.MediaUrl)
                node.props.remove(PropertyKind.MediaAsset)
            }
        }
        if (mutation.property == PropertyKind.MediaAsset) {
            // An asset registered already is checked now; one registered later is checked
            // when the player opens it, and fails there with Unsupported.
            val id = (mutation.value as? PropertyValue.Integer)?.value?.toInt()
            val asset = id?.let { assets.asset(it) }
            val refusal = when {
                asset == null -> null
                asset !is Asset.Bytes -> "asset $id is not registered as bytes"
                asset.bytes.size > MEDIA_ASSET_LIMIT_BYTES ->
                    "asset $id is ${asset.bytes.size} bytes; a player keeps at most $MEDIA_ASSET_LIMIT_BYTES"
                else -> null
            }
            if (refusal != null) {
                fail(TableError.INVALID_MEDIA_COMMAND, "${node.widget} ${node.id}: $refusal; it plays nothing")
                node.props.remove(PropertyKind.MediaAsset)
            }
        }
        if (mutation.property == PropertyKind.OnBackRequested) {
            val changed = if (mutation.value is PropertyValue.Integer) backNodes.add(node.id) else backNodes.remove(node.id)
            if (changed) backRevision++
        }
        // A node under an overlay is heard only while the overlay is open.
        if (mutation.property == PropertyKind.Open && backNodes.isNotEmpty()) backRevision++
        if (mutation.property == PropertyKind.FontFeatureSettings) {
            node.fontFeatures = (mutation.value as? PropertyValue.Bytes)?.value?.let { bytes ->
                fontFeatureSettings(bytes) { why ->
                    fail(
                        TableError.INVALID_FONT_FEATURES,
                        "font features on node ${node.id}: $why; the text is drawn without them",
                    )
                }
            }
        }
        if (mutation.property == PropertyKind.SpanFontFeatures) {
            node.spanFontFeatures = (mutation.value as? PropertyValue.Bytes)?.value?.let { bytes ->
                spanFontFeatureSettings(bytes) { why ->
                    fail(
                        TableError.INVALID_FONT_FEATURES,
                        "span font features on node ${node.id}: $why; the text is drawn without span font features",
                    )
                }
            }
        }
        if (mutation.property == PropertyKind.SpanMetrics) {
            node.spanMetrics = (mutation.value as? PropertyValue.Bytes)?.value?.let { bytes ->
                SpanMetricRecords.decodeBlob(bytes) { why ->
                    fail(
                        TableError.INVALID_SPAN_METRICS,
                        "span metrics on node ${node.id}: $why; the text is drawn without span metrics",
                    )
                }
            }?.takeIf { it.isNotEmpty() }
        }
        // The revision of a scroll container's own stated move. Where a scroll request is
        // already waiting from this batch, its place among them is kept, so the two are
        // applied in the order the batch wrote them.
        if (mutation.property == PropertyKind.Count && node.scroll != null) {
            node.scroll.stated(batchSerial, (mutation.value as? PropertyValue.Integer)?.value ?: 0L)
        }
    }

    private fun setModifier(mutation: Mutation.SetModifier) {
        val node = nodes[mutation.nodeId] ?: return fail(
            TableError.UNKNOWN_NODE,
            "SetModifier for unknown node ${mutation.nodeId}",
        )
        if (mutation.index < 0 || mutation.index > MAX_MODIFIERS) {
            fail(TableError.INVALID_INDEX, "modifier index ${mutation.index} out of range")
            return
        }
        val modifier = mutation.modifier
        if (modifier is ProtocolModifier.BackgroundBrush && !(modifier.tile_width > 0f && modifier.tile_height > 0f)) {
            // A step that is not a size has no copies to place: a repeat would never end and
            // a single copy has no tile to be. The modifier is refused and the slot keeps
            // what it held.
            fail(
                TableError.INVALID_MODIFIER,
                "BackgroundBrush modifier on node ${mutation.nodeId} repeats every " +
                    "${modifier.tile_width} by ${modifier.tile_height} dp; both must be more than zero",
            )
            return
        }
        if (modifier is ProtocolModifier.Semantics && modifier.state and SEMANTICS_STATE_MASK.inv() != 0) {
            // A bit this renderer has no meaning for is a newer or a broken Host. Guessing
            // would announce a control as something it is not, so the modifier is refused
            // and the slot keeps what it held.
            val unknown = modifier.state and SEMANTICS_STATE_MASK.inv()
            fail(
                TableError.INVALID_MODIFIER,
                "Semantics modifier on node ${mutation.nodeId} sets state or action bits this renderer " +
                    "does not know: 0x${unknown.toString(16)}",
            )
            return
        }
        if (modifier is ProtocolModifier.Mask && !maskFlagsAreKnown(modifier.flags)) {
            // A repeat or a size this renderer has no meaning for is a newer or a broken
            // Host. The modifier is refused and the slot keeps what it held.
            fail(
                TableError.INVALID_MODIFIER,
                "Mask modifier on node ${mutation.nodeId} has flags 0x${modifier.flags.toString(16)}; the repeat " +
                    "must be 0 to 5, the size mode 0 to 3 and the two bytes above them 0",
            )
            return
        }
        if (modifier is ProtocolModifier.SizeMotion) {
            val problem = dev.darkpyonix.composerust.ui.sizeMotionProblem(modifier)
            if (problem != null) {
                // A newer or a broken Host. The modifier is refused and the slot keeps what
                // it held, so the node keeps the size it had.
                fail(
                    TableError.INVALID_MODIFIER,
                    "SizeMotion modifier on node ${mutation.nodeId} cannot be played: $problem",
                )
                return
            }
        }
        if (modifier is ProtocolModifier.Backdrop && !backdropIsDrawable(modifier.blurDp, modifier.saturation)) {
            // Reported and kept: the node still has a surface, and what it is drawn with is
            // the one part of the modifier that can be honoured, its tint.
            fail(
                TableError.INVALID_MODIFIER,
                "Backdrop modifier on node ${mutation.nodeId} blurs by ${modifier.blurDp} dp at saturation " +
                    "${modifier.saturation}; both must be numbers of zero or more, so the node is painted with its tint",
            )
        }
        while (node.modifiers.size <= mutation.index) {
            node.modifiers.add(ProtocolModifier.Empty)
        }
        val replaced = node.modifiers[mutation.index]
        node.modifiers[mutation.index] = mutation.modifier
        // Counted, so that an application with no material, which is most of them, answers a
        // window that asks about one without walking its tree.
        if (replaced is ProtocolModifier.Material) materials--
        if (mutation.modifier is ProtocolModifier.Material) materials++
    }

    /**
     * How many nodes are made of a material.
     *
     * Zero for almost every screen. One is enough for the window to need a backdrop, and
     * which part of it actually shows through is decided where the material is drawn: a
     * sidebar made of glass is glass, and a page that paints itself covers what is behind
     * it exactly as an ordinary page does.
     */
    private var materials: Int by mutableStateOf(0)

    /** True where some node asked to be made of a material. */
    internal val asksForMaterial: Boolean get() = materials > 0

    private fun insert(parentId: Int, nodeId: Int, index: Int) {
        // Node id 0 is the "no node" sentinel. The Host uses it for a Dioxus
        // placeholder: an empty `for` body still has a position in the parent, but nothing
        // to draw. It occupies no slot here, and the Host's later Insert for the real
        // children carries the position the placeholder stood at, so indices still line up.
        if (nodeId == ROOT_ID) return
        if (!nodes.containsKey(nodeId)) {
            fail(TableError.UNKNOWN_NODE, "Insert of unknown node $nodeId")
            return
        }
        if (parentId != ROOT_ID && !nodes.containsKey(parentId)) {
            fail(TableError.UNKNOWN_NODE, "Insert into unknown parent $parentId")
            return
        }
        // A platform view covers its node, so nothing drawn under it would be seen.
        if (nodes[parentId]?.widget == WidgetKind.NativeView) {
            fail(TableError.INVALID_CHILDREN, "Insert of node $nodeId into NativeView $parentId, which takes no children")
            return
        }
        // A window is a child of the root and nothing else, and what is drawn in one
        // window cannot be moved into another: a composition is per window and Compose has
        // no way to hand a node from one scene to the next. Both are the Host's
        // mistake; the tree is left as it was and the process goes on.
        if (nodes[nodeId]?.widget == WidgetKind.Window && parentId != ROOT_ID) {
            fail(TableError.MISPLACED_WINDOW, "Window $nodeId must be a child of the root, not of $parentId")
            return
        }
        val from = windowOf(nodes[nodeId]?.parentId ?: ROOT_ID)
        if (from != null && from != windowOf(parentId)) {
            fail(
                TableError.MOVE_BETWEEN_WINDOWS,
                "node $nodeId cannot move from window $from to $parentId",
            )
            return
        }
        // A node cannot be placed under itself or under one of its own descendants: the
        // parent chain would then have no root, and anything that follows it, drawing the
        // tree or walking up from a node, recurses until the stack runs out. The tree the
        // Renderer already has is left exactly as it was.
        if (nodeId == parentId || isDescendant(parentId, nodeId)) {
            fail(
                TableError.CYCLIC_INSERT,
                "Insert of node $nodeId under $parentId would make $nodeId its own ancestor",
            )
            return
        }
        detach(nodeId)
        val siblings = childrenOf(parentId) ?: return
        // `index` is unsigned on the wire; u32::MAX means "append".
        val position = if (index.toLong() and 0xFFFF_FFFFL > siblings.size.toLong()) {
            siblings.size
        } else {
            index
        }
        siblings.add(position, nodeId)
        nodes[nodeId]?.parentId = parentId
        // A node that hears back may have moved into or out of a window, or under an overlay.
        if (backNodes.isNotEmpty()) backRevision++
    }

    private fun remove(nodeId: Int) {
        // The placeholder sentinel was never materialised, so removing it is a no-op.
        if (nodeId == ROOT_ID) return
        if (!nodes.containsKey(nodeId)) {
            fail(TableError.UNKNOWN_NODE, "Remove of unknown node $nodeId")
            return
        }
        detach(nodeId)
        removeSubtree(nodeId)
    }

    private fun removeSubtree(nodeId: Int) {
        val node = nodes.remove(nodeId) ?: return
        nodeIds.remove(nodeId)
        node.removed = true
        if (codeNodes.remove(nodeId) != null) {
            codeNodeList.remove(node)
            node.code?.let(documentHistories::remove)
            // A query the editor had not answered yet is answered now, with nothing on
            // screen: it never will be otherwise.
            for (request in node.code?.abandonQueries().orEmpty()) {
                outbox += HostEvent.PositionRect(nodeId, 0L, request, false, 0f, 0f, 0f, 0f)
            }
        }
        node.scroll?.let(scrolls::forget)
        if (backNodes.remove(nodeId)) backRevision++
        if (node.nativeHandle != 0L) nativeHandles.remove(node.nativeHandle)
        // The platform's player goes with its node, and only then: a player moved to
        // another parent keeps playing.
        node.media?.release()
        node.media = null
        node.mediaCommands.clear()
        node.webPending.clear()
        if (node.widget == WidgetKind.Window) {
            windowThemes.remove(nodeId)
            fileDialogs.windowRemoved(nodeId)
            // What was waiting to be said there answered a screen that is gone.
            messageLines.remove(nodeId)?.clear()
        }
        animations.removeNode(nodeId)
        materials -= node.modifiers.count { it is ProtocolModifier.Material }
        node.children.toList().forEach(::removeSubtree)
    }

    /**
     * Appends to a Text node's content. Streaming sends only the new tail, so the
     * batch does not grow with the text already on screen.
     */
    private fun appendText(mutation: Mutation.AppendText) {
        val node = nodes[mutation.nodeId] ?: return fail(
            TableError.UNKNOWN_NODE,
            "AppendText for unknown node ${mutation.nodeId}",
        )
        if (!supportsProperty(node.widget, PropertyKind.Text)) {
            fail(TableError.UNSUPPORTED_PROPERTY, "AppendText on ${node.widget}")
            return
        }
        revision += 1
        node.props[PropertyKind.Text] = PropertyValue.Text(node.text(PropertyKind.Text) + mutation.text)
    }

    private fun setText(mutation: Mutation.SetText) {
        val node = nodes[mutation.nodeId] ?: return fail(
            TableError.UNKNOWN_NODE,
            "SetText for unknown node ${mutation.nodeId}",
        )
        if (node.widget != WidgetKind.TextField) {
            fail(TableError.UNSUPPORTED_PROPERTY, "SetText on ${node.widget}")
            return
        }
        revision += 1
        node.hostText = HostText(
            text = mutation.text,
            selectionStart = mutation.selectionStart,
            selectionEnd = mutation.selectionEnd,
            revision = revision,
        )
    }

    /**
     * True when [nodeId] is [candidate] itself or sits below it, found by walking up from
     * [nodeId] rather than down, so the cost is the depth of the tree and not its size.
     *
     * The walk is bounded by the number of nodes, so even a chain that already loops ends
     * the walk instead of running forever.
     */
    private fun isDescendant(nodeId: Int, candidate: Int): Boolean {
        var current = nodeId
        var steps = nodes.size
        while (current != ROOT_ID && steps-- > 0) {
            if (current == candidate) return true
            current = nodes[current]?.parentId ?: return false
        }
        return false
    }

    private fun detach(nodeId: Int) {
        val parent = nodes[nodeId]?.parentId ?: ROOT_ID
        childrenOf(parent)?.remove(nodeId)
        rootChildren.remove(nodeId)
        nodes[nodeId]?.parentId = ROOT_ID
    }

    private fun childrenOf(parentId: Int): MutableList<Int>? =
        if (parentId == ROOT_ID) rootChildren else nodes[parentId]?.children

    private fun fail(code: Int, message: String) {
        errors += TableError(code, message)
    }

    /**
     * Records a protocol error found outside the batch itself, such as a measure request
     * naming a font that was never registered. It is reported with the batch's own errors,
     * after the call it was found in has returned, so the Host is never re-entered.
     */
    internal fun report(code: Int, message: String) = fail(code, message)

    /**
     * [report], unless the same error is already waiting to be reported. For a mistake a
     * Host makes in every request of a kind, which is one thing to fix however many
     * requests it was made in.
     */
    internal fun reportOnce(code: Int, message: String) {
        if (errors.none { it.code == code && it.message == message }) fail(code, message)
    }

    companion object {
        /** Node id 0 is the Host's "no node" sentinel, so it names the virtual root. */
        const val ROOT_ID: Int = 0
        private const val MAX_MODIFIERS = 64

        /** The lazy containers, which scroll by item and have no content coordinates. */
        internal val LAZY_CONTAINERS: Set<WidgetKind> =
            setOf(WidgetKind.LazyColumn, WidgetKind.LazyRow, WidgetKind.LazyGrid)

        /** Every widget that takes a scroll request and can report its position. */
        internal val SCROLL_CONTAINERS: Set<WidgetKind> =
            LAZY_CONTAINERS + setOf(WidgetKind.ScrollColumn, WidgetKind.ScrollRow, WidgetKind.CodeEditor)

        /** The widgets that draw their children only while they are open. */
        internal val OVERLAYS: Set<WidgetKind> =
            setOf(WidgetKind.Dialog, WidgetKind.Sheet, WidgetKind.Menu, WidgetKind.Popover)

        /** The widgets that can hear a request to go back: the layout containers and a window. */
        internal val BACK_LISTENERS: Set<WidgetKind> = setOf(
            WidgetKind.Column,
            WidgetKind.Row,
            WidgetKind.Box,
            WidgetKind.Card,
            WidgetKind.Surface,
            WidgetKind.ScrollColumn,
            WidgetKind.ScrollRow,
            WidgetKind.SelectionContainer,
            WidgetKind.Spacer,
            WidgetKind.FlowRow,
            WidgetKind.AbsoluteBox,
            WidgetKind.Window,
        )

        /**
         * The widgets that can hear the nested scroll inside them: the layout containers a
         * screen is built from, the lazy lists and the code editor. Each of them can hold a
         * scroll container or be one.
         */
        internal val NESTED_SCROLL_LISTENERS: Set<WidgetKind> = setOf(
            WidgetKind.Column,
            WidgetKind.Row,
            WidgetKind.Box,
            WidgetKind.Card,
            WidgetKind.Surface,
            WidgetKind.ScrollColumn,
            WidgetKind.ScrollRow,
            WidgetKind.SelectionContainer,
            WidgetKind.Spacer,
            WidgetKind.LazyColumn,
            WidgetKind.LazyRow,
            WidgetKind.LazyGrid,
            WidgetKind.CodeEditor,
        )

        /** The widgets that can take text from the input method without being a text field. */
        internal val BOX_TEXT_INPUT_WIDGETS: Set<WidgetKind> =
            setOf(WidgetKind.Box, WidgetKind.Column, WidgetKind.Row, WidgetKind.AbsoluteBox)

        internal fun supportsProperty(widget: WidgetKind, property: PropertyKind): Boolean =
            when (property) {
                // The name assistive technology reads can be given to any node.
                PropertyKind.AccessibleName -> true
                // The option a combobox points at goes on whichever node declared the
                // combobox role, and that role can be declared on any node.
                PropertyKind.ActiveDescendant -> true

                // Colours and size of the selection controls.
                PropertyKind.TrackColor -> widget == WidgetKind.Switch || widget == WidgetKind.Slider || widget == WidgetKind.ProgressIndicator
                PropertyKind.ThumbColor -> widget == WidgetKind.Switch || widget == WidgetKind.Slider

                PropertyKind.ActiveTrackColor -> widget == WidgetKind.Slider
                PropertyKind.ThumbSize -> widget == WidgetKind.Slider
                // The shadow under a switch's thumb and the line around its track.
                PropertyKind.ThumbElevation,
                PropertyKind.TrackBorder,
                -> widget == WidgetKind.Switch

                // A radio button's ring is its container and its dot its check.
                PropertyKind.ContainerColor,
                PropertyKind.CheckColor,
                -> widget == WidgetKind.Checkbox || widget == WidgetKind.RadioButton

                PropertyKind.ControlSize -> widget == WidgetKind.Switch ||
                    widget == WidgetKind.Checkbox ||
                    widget == WidgetKind.RadioButton

                // The mixed state and the border colour belong to a Checkbox alone: a radio
                // button and a switch have no third state, and their outlines are the ring
                // and the track.
                PropertyKind.Indeterminate,
                PropertyKind.OutlineColor,
                PropertyKind.OutlineWidth,
                PropertyKind.MixedFill,
                PropertyKind.MixedBar,
                -> widget == WidgetKind.Checkbox

                // A linear layout gathers the radio buttons inside it into one group.
                PropertyKind.RadioGroup -> widget == WidgetKind.Column || widget == WidgetKind.Row

                // Event properties carry handler ids and are valid on any widget.
                PropertyKind.OnClick,
                PropertyKind.OnValueChange,
                PropertyKind.OnSubmit,
                PropertyKind.OnFocusLost,
                PropertyKind.OnFocusGained,
                PropertyKind.OnKeyDown,
                PropertyKind.OnKeyUp,
                PropertyKind.OnRangeRequested,
                PropertyKind.OnDismiss,
                // Any node's size can move under a motion role, so any node may hear it
                // settle. One without the role hears nothing, which is not an error: the
                // role can come and go with the screen's state.
                PropertyKind.OnMotionFinished,
                -> true

                // The scroll report belongs to the widgets that scroll.
                PropertyKind.OnScrollChanged -> widget in SCROLL_CONTAINERS

                // A request to go back is heard by the containers a screen is built from,
                // and by the window they are in.
                PropertyKind.OnBackRequested -> widget in BACK_LISTENERS

                // A nested scroll subscription, handler and mask, belongs to the widgets that
                // can hold a scroll or be one.
                PropertyKind.OnNestedScroll,
                PropertyKind.NestedScrollKinds,
                -> widget in NESTED_SCROLL_LISTENERS

                // Whether a platform view shows, and who hears its focus move. A `WebView` is
                // a platform view slot whose view the renderer makes, so it takes both.
                PropertyKind.NativeVisible,
                PropertyKind.OnNativeViewFocus,
                -> widget == WidgetKind.NativeView || widget == WidgetKind.WebView

                // What a web view loads, how its view is made, and who hears what the page does.
                PropertyKind.WebUrl,
                PropertyKind.WebHtml,
                PropertyKind.WebBaseUrl,
                PropertyKind.WebDevTools,
                PropertyKind.WebProfile,
                PropertyKind.WebDocumentStartScripts,
                PropertyKind.WebUserAgentSuffix,
                PropertyKind.WebSchemes,
                PropertyKind.WebAllowedOrigins,
                PropertyKind.WebFileRoot,
                PropertyKind.OnWebNavigationStarting,
                PropertyKind.OnWebNewWindowRequested,
                PropertyKind.OnWebLoadFinished,
                PropertyKind.OnWebTitleChanged,
                PropertyKind.OnWebMessage,
                PropertyKind.OnWebResourceRequested,
                PropertyKind.OnWebResourceCancelled,
                PropertyKind.OnWebScriptResult,
                PropertyKind.OnWebFocusLeaving,
                PropertyKind.OnWebProcessGone,
                PropertyKind.OnWebViewUnavailable,
                -> widget == WidgetKind.WebView

                // A media player's source, the state the Host wants, its controls and its
                // listeners. A poster is a video's alone.
                PropertyKind.MediaUrl,
                PropertyKind.MediaAsset,
                PropertyKind.MediaPlaying,
                PropertyKind.MediaMuted,
                PropertyKind.MediaVolume,
                PropertyKind.MediaLooping,
                PropertyKind.MediaRate,
                PropertyKind.MediaControls,
                PropertyKind.MediaPositionIntervalMs,
                PropertyKind.MediaDescription,
                PropertyKind.MediaBackground,
                PropertyKind.OnMediaStateChanged,
                PropertyKind.OnMediaError,
                -> widget == WidgetKind.VideoPlayer || widget == WidgetKind.AudioPlayer

                PropertyKind.VideoPoster -> widget == WidgetKind.VideoPlayer

                // Pointer subscription, cursor and selectability belong to the nodes a
                // pointer can sit over as a region: the containers, text and the HTML
                // region root. A picker takes only its value, range and events.
                PropertyKind.OnPointer,
                PropertyKind.PointerKinds,
                PropertyKind.Cursor,
                PropertyKind.UserSelect,
                // A dragged window passing over a node, and the key a node is pulled out
                // into a window under, belong to the same containers a pointer can sit over.
                PropertyKind.OnWindowDragOver,
                PropertyKind.TearOffKey,
                -> widget == WidgetKind.Text ||
                    widget == WidgetKind.Column ||
                    widget == WidgetKind.Row ||
                    widget == WidgetKind.Box ||
                    widget == WidgetKind.Card ||
                    widget == WidgetKind.Surface ||
                    widget == WidgetKind.ScrollColumn ||
                    widget == WidgetKind.ScrollRow ||
                    widget == WidgetKind.SelectionContainer ||
                    widget == WidgetKind.Spacer ||
                    widget == WidgetKind.AbsoluteBox ||
                    // An editor's own pointer events take the same mask of kinds.
                    (widget == WidgetKind.CodeEditor && property == PropertyKind.PointerKinds)

                // A Tooltip's text is the explanation it shows, and its description in the
                // accessibility tree. A destination's is its label.
                PropertyKind.Text ->
                    widget == WidgetKind.Text ||
                        widget == WidgetKind.Button ||
                        widget == WidgetKind.TextField ||
                        widget == WidgetKind.Tooltip ||
                        widget == WidgetKind.NavigationItem ||
                        // A bar's is the window's title, where that bar is the window's
                        // caption. It is a property rather than a child because three
                        // design systems centre it, and a bar whose children are an
                        // arbitrary tree gives no way to tell which of them to centre.
                        widget == WidgetKind.TopAppBar ||
                        // A chip's label, and the name of the one action a screen is about,
                        // which is its accessible name where the system draws the glyph
                        // alone.
                        widget == WidgetKind.Chip ||
                        widget == WidgetKind.FloatingAction ||
                        // A badge's short word, shown where a count would be.
                        widget == WidgetKind.Badge ||
                        // A split pane's is its divider's name for a screen reader.
                        widget == WidgetKind.SplitPane ||
                        // A code editor's document as the Host opened it. A text equal to
                        // what the editor holds changes nothing; a different one opens a
                        // new document.
                        widget == WidgetKind.CodeEditor

                // Note: SpacerProps has width and height in the Rust schema, but there are
                // no matching PropertyKind variants, so a Spacer can only be sized with
                // modifiers.
                PropertyKind.Placeholder -> widget == WidgetKind.TextField
                PropertyKind.Multiline -> widget == WidgetKind.TextField
                PropertyKind.PlaceholderColor,
                PropertyKind.CaretColor,
                -> widget == WidgetKind.TextField
                PropertyKind.Enabled -> widget != WidgetKind.Spacer

                // Windowing properties belong to the lazy container alone.
                PropertyKind.ItemCount ->
                    widget == WidgetKind.LazyColumn ||
                        widget == WidgetKind.LazyRow ||
                        widget == WidgetKind.LazyGrid
                PropertyKind.ItemKey, PropertyKind.ItemIndex -> true

                // Design primitives, resolved against the design system's token table when
                // the node is drawn.
                PropertyKind.TypeRole,
                PropertyKind.FontSize,
                PropertyKind.FontWeight,
                PropertyKind.LineHeight,
                PropertyKind.LetterSpacing,
                PropertyKind.Color,
                PropertyKind.TextAlign,
                PropertyKind.MaxLines,
                PropertyKind.Overflow,
                -> widget == WidgetKind.Text ||
                    widget == WidgetKind.Button ||
                    widget == WidgetKind.TextField ||
                    // An editor takes the rung of the type ladder, the size and the row
                    // height. Its ink is the design system's or a colour run's, and it
                    // neither aligns nor cuts off its lines.
                    (
                        widget == WidgetKind.CodeEditor &&
                            (
                                property == PropertyKind.TypeRole ||
                                    property == PropertyKind.FontSize ||
                                    property == PropertyKind.LineHeight
                                )
                        ) ||
                    // A chip's label takes a line limit and an overflow, as a button's does.
                    (
                        widget == WidgetKind.Chip &&
                            (property == PropertyKind.MaxLines || property == PropertyKind.Overflow)
                        ) ||
                    // An icon takes a tint through the same Paint attribute text does, and
                    // so does a destination: its icon and label are properties rather than
                    // a child tree, so there is no Text node underneath to colour instead.
                    (
                        property == PropertyKind.Color &&
                            (
                                widget == WidgetKind.Icon ||
                                    widget == WidgetKind.NavigationItem ||
                                    // A tab strip's selection mark, and a slider's
                                    // filled track and thumb. Both are drawn rather
                                    // than written, so there is no Text underneath to
                                    // colour instead.
                                    widget == WidgetKind.Tabs ||
                                    widget == WidgetKind.Slider ||
                                    widget == WidgetKind.ProgressIndicator ||
                                    // A badge's fill. Only its role is read: a badge
                                    // has no literal colour.
                                    widget == WidgetKind.Badge ||
                                    // A layout container's colour is the one the text
                                    // inside it inherits, as CSS `color` is.
                                    widget in INHERITS_TEXT_COLOR
                                )
                        )

                PropertyKind.Arrangement,
                PropertyKind.Spacing,
                PropertyKind.SpaceRole,
                PropertyKind.Alignment,
                -> widget == WidgetKind.Column ||
                    widget == WidgetKind.Row ||
                    widget == WidgetKind.Box ||
                    widget == WidgetKind.LazyColumn ||
                    widget == WidgetKind.LazyRow ||
                    widget == WidgetKind.ScrollColumn ||
                    widget == WidgetKind.ScrollRow ||
                    widget == WidgetKind.FileDropTarget

                PropertyKind.Variant -> widget == WidgetKind.Button

                // An asset id is the whole of what a picture carries. The bytes were read
                // at registration and the id is what crosses per frame.
                PropertyKind.Asset ->
                    widget == WidgetKind.Image || widget == WidgetKind.Icon

                // A picture drawn as an icon, in the icon's colour.
                PropertyKind.IconAsset -> widget == WidgetKind.Icon

                // The pickers carry a value and the ends of the range it may take, in the
                // widget's own unit; a slider carries a position between the same two
                // ends. Nothing here says how the value should be reached.
                PropertyKind.Value,
                PropertyKind.Min,
                PropertyKind.Max,
                -> widget == WidgetKind.DatePicker ||
                    widget == WidgetKind.TimePicker ||
                    widget == WidgetKind.Slider ||
                    // A split pane's side pane width in dp, and the range it may be dragged
                    // over.
                    widget == WidgetKind.SplitPane ||
                    // An indicator's value is how far along it is, and it has no range.
                    (property == PropertyKind.Value && widget == WidgetKind.ProgressIndicator) ||
                    // A scroll container's target scroll offset in dp when the Host asks
                    // to jump or animate to a position.
                    (
                        property == PropertyKind.Value &&
                            (widget == WidgetKind.ScrollColumn || widget == WidgetKind.ScrollRow)
                        ) ||
                    // A Canvas's reference coordinate space (width in Min, height in Max)
                    // when its commands are written in fractional or view-box coordinates.
                    (
                        (property == PropertyKind.Min || property == PropertyKind.Max) &&
                            widget == WidgetKind.Canvas
                        )

                // One boolean for the three toggles: a selected radio button and a switch
                // that is on are the same fact.
                PropertyKind.Checked ->
                    widget == WidgetKind.Checkbox ||
                        widget == WidgetKind.RadioButton ||
                        widget == WidgetKind.Switch ||
                        // A chosen chip or a selected menu item is the same fact again.
                        widget == WidgetKind.Chip ||
                        widget == WidgetKind.Button

                PropertyKind.Steps -> widget == WidgetKind.Slider

                PropertyKind.Determinate,
                PropertyKind.Circular,
                -> widget == WidgetKind.ProgressIndicator ||
                    // On a scroll container, Determinate says whether a requested scroll
                    // animates or jumps immediately.
                    (
                        property == PropertyKind.Determinate &&
                            (widget == WidgetKind.ScrollColumn || widget == WidgetKind.ScrollRow)
                        )

                PropertyKind.Vertical -> widget == WidgetKind.Divider

                // The overlays seed the Renderer's own open state; the tab strip seeds its
                // own selection. Neither is read back every frame.
                PropertyKind.Open -> widget == WidgetKind.Dialog ||
                    widget == WidgetKind.Menu ||
                    // A sheet is an overlay on the same terms as a dialog.
                    widget == WidgetKind.Sheet ||
                    // A popover's is read every time: the Host owns it.
                    widget == WidgetKind.Popover

                // A custom scrim colour for modal and popup overlays.
                PropertyKind.Scrim -> widget == WidgetKind.Dialog ||
                    widget == WidgetKind.Menu ||
                    widget == WidgetKind.Sheet ||
                    // On a popover it is also a boolean: whether to dim the window at all.
                    widget == WidgetKind.Popover

                // The side of its anchor a popover opens on, the edge it lines up with,
                // and the gap between the two.
                PropertyKind.Placement,
                PropertyKind.Align,
                PropertyKind.OffsetDp,
                // The node a popover opens beside instead of its anchor.
                PropertyKind.PopoverSideBox,
                -> widget == WidgetKind.Popover
                // A field drawn without the design system's frame.
                PropertyKind.Bare -> widget == WidgetKind.TextField ||
                    widget == WidgetKind.Dropdown
                // A wrapping row's gaps, alignments and per-line limit. Only it lays out by
                // lines, so no other widget has anything to read them for.
                PropertyKind.HorizontalSpacing,
                PropertyKind.VerticalSpacing,
                PropertyKind.HorizontalAlignment,
                PropertyKind.VerticalAlignment,
                PropertyKind.MaxItemsInEachRow,
                -> widget == WidgetKind.FlowRow
                // A Dropdown's selection is a position in its own children, the same thing
                // a tab strip's selection is.
                PropertyKind.SelectedIndex ->
                    widget == WidgetKind.Tabs ||
                        widget == WidgetKind.Dropdown ||
                        // Which destination of a set is the current one, counted over the
                        // destinations rather than over all the children.
                        widget == WidgetKind.Navigation ||
                        // Which pane shows when a split pane shows one at a time.
                        widget == WidgetKind.SplitPane
                // Drawing commands belong to the Canvas alone: no other widget draws
                // anything the Host described command by command.
                PropertyKind.Commands -> widget == WidgetKind.Canvas

                // The meaning of an icon. A meaning, never a picture: the artwork is the
                // design system's. A destination carries one, and so does a button,
                // because every toolbar worth copying is a row of icon buttons and
                // nothing else in the vocabulary can place one.
                PropertyKind.Icon ->
                    widget == WidgetKind.NavigationItem ||
                        widget == WidgetKind.Button ||
                        // A glyph before a chip's label, and what the one action a screen
                        // is about means.
                        widget == WidgetKind.Chip ||
                        widget == WidgetKind.FloatingAction ||
                        // An icon that is a role by itself, with no asset behind it.
                        widget == WidgetKind.Icon

                // Which part of a screen's frame a subtree fills. Only the wrapper a
                // Scaffold puts around a slot carries it.
                PropertyKind.Slot -> widget == WidgetKind.ScaffoldSlot

                // Which named group of a strip a destination is in. Only a destination
                // has one: a group is a run of them, and nothing else in a strip is in a
                // run of anything.
                PropertyKind.Section -> widget == WidgetKind.NavigationItem

                // Runs of different treatment inside one string.
                PropertyKind.Spans -> widget == WidgetKind.Text

                // What text laid out by CSS needs: its own fonts, where its lines may
                // break, its tab stops, sizes the system's font scale leaves alone, and
                // whether it wraps at all. A Text, and its own list of fonts on a TextField
                // A control's label is set by the design system.
                PropertyKind.Font ->
                    widget == WidgetKind.Text ||
                        widget == WidgetKind.TextField ||
                        // An editor set in the application's own monospace list.
                        widget == WidgetKind.CodeEditor

                // Where lines break, in a Text and in a field's typed text and placeholder.
                PropertyKind.WordBreak,
                PropertyKind.OverflowWrap,
                -> widget == WidgetKind.Text || widget == WidgetKind.TextField

                // OpenType features, such as digits of one width. They pick a form the font
                // has rather than another font, so text with a role takes them too.
                // An editor takes them for its text, to turn off the ligatures a coding font
                // draws by default.
                PropertyKind.FontFeatureSettings ->
                    widget == WidgetKind.Text || widget == WidgetKind.TextField ||
                        widget == WidgetKind.CodeEditor

                // A line height that is a multiple of the font size, on a text and on the
                // labels that are text: a button's, a chip's, and a field's typed text and
                // placeholder.
                PropertyKind.LineHeightEm ->
                    widget == WidgetKind.Text ||
                        widget == WidgetKind.Button ||
                        widget == WidgetKind.Chip ||
                        widget == WidgetKind.TextField

                PropertyKind.SpanFonts,
                PropertyKind.SpanFontFeatures,
                PropertyKind.SpanMetrics,
                PropertyKind.TabSize,
                PropertyKind.AbsoluteSize,
                PropertyKind.SoftWrap,
                -> widget == WidgetKind.Text

                // How large an HTML island is drawn. Only the island's root has one.
                PropertyKind.IslandZoom -> widget == WidgetKind.AbsoluteBox

                // How many a badge counts, how many things a destination holds, or the
                // revision of a programmatic scroll request.
                PropertyKind.Count ->
                    widget == WidgetKind.Badge ||
                        widget == WidgetKind.NavigationItem ||
                        widget == WidgetKind.ScrollColumn ||
                        widget == WidgetKind.ScrollRow

                // Whether a split pane's side pane may be folded away, a dropdown rests as
                // a closed field on every design system, or a linear layout sizes its cross
                // axis to its largest child.
                PropertyKind.Collapsible ->
                    widget == WidgetKind.SplitPane ||
                        widget == WidgetKind.Dropdown ||
                        widget == WidgetKind.Row ||
                        widget == WidgetKind.Column

                // What a button is apart from its emphasis: a plain one, or a key of a
                // dense grid. Only a button has a kind; a chip or a floating action is
                // already its own component.
                PropertyKind.ButtonKind -> widget == WidgetKind.Button

                // A code editor's lists, its tab width and the handlers only it reports to.
                PropertyKind.Decorations,
                PropertyKind.SyntaxSpans,
                PropertyKind.TabWidth,
                PropertyKind.InsertSpaces,
                PropertyKind.OnEditRejected,
                PropertyKind.OnHover,
                PropertyKind.OnSave,
                PropertyKind.OnDecorationClick,
                PropertyKind.Folds,
                PropertyKind.GutterDecorations,
                PropertyKind.OnSelectionChange,
                PropertyKind.OnVisibleRangeChange,
                PropertyKind.OnEditorFocusChange,
                PropertyKind.OnFoldChange,
                // Whether it draws line numbers, how its gutter is spaced, the colours of
                // its own parts, and the handlers of its row height and scroll offset.
                PropertyKind.LineNumbers,
                PropertyKind.GutterMinWidthDp,
                PropertyKind.GutterPaddingDp,
                PropertyKind.TextInsetDp,
                PropertyKind.FoldColumnWidthDp,
                PropertyKind.CodeEditorColors,
                PropertyKind.OnCodeMetrics,
                PropertyKind.OnCodeScrolled,
                // The handler told where the caret is drawn, and the one offered keys
                // before the editor handles them.
                PropertyKind.OnCaretRect,
                PropertyKind.OnKeyPreview,
                // The handler told what became of each grouped edit.
                PropertyKind.OnEditGroupResult,
                // The handler of its pointer events with the text under them. The kinds it
                // hears are the node's `PointerKinds`, below.
                PropertyKind.OnCodePointer,
                // Whether it draws a minimap, and on which side, and its view zones.
                PropertyKind.Minimap,
                PropertyKind.ViewZones,
                PropertyKind.WordWrap,
                // Room that scrolls with the text, and a gutter whose columns stay put.
                PropertyKind.ContentPaddingDp,
                PropertyKind.FixedGutterColumns,
                // The name its document's undo history is kept under.
                PropertyKind.DocumentKey,
                -> widget == WidgetKind.CodeEditor

                PropertyKind.OnCompositionChange ->
                    widget == WidgetKind.CodeEditor || widget == WidgetKind.TextField

                // Text from the input method for a node that draws its own, such as a
                // terminal. The containers a focusable element is drawn as: the property is
                // what makes one take platform text input, so a widget that is not one of
                // them would hold a session nothing can type into.
                PropertyKind.OnTextInput,
                // Where such a node draws its caret, for the input method's candidate window.
                PropertyKind.TextInputCaret,
                -> widget in BOX_TEXT_INPUT_WIDGETS

                // The handler a text field asks before it pastes. A code editor pastes on
                // its own and asks nobody.
                PropertyKind.OnPaste -> widget == WidgetKind.TextField

                // Files over a node, files that left it and files let go on it. Only the
                // widget that exists to receive them, because a handler is attached
                // whether or not a screen supplied one: on any container these would cost
                // every container in the tree records for saying nothing.
                PropertyKind.OnFilesEntered,
                PropertyKind.OnFilesLeft,
                PropertyKind.OnFilesDropped,
                -> widget == WidgetKind.FileDropTarget

                // How wide a grid's columns are, said as a count or as a minimum.
                PropertyKind.Columns,
                PropertyKind.MinColumnWidth,
                -> widget == WidgetKind.LazyGrid

                // A window's own properties and handlers. The platform
                // layer reads them; the table only keeps them on the node.
                PropertyKind.WindowTitle,
                PropertyKind.WindowSize,
                PropertyKind.WindowMinSize,
                PropertyKind.WindowResizable,
                PropertyKind.ReportSize,
                PropertyKind.WindowChrome,
                PropertyKind.WindowTitleBar,
                PropertyKind.WindowTitleBarHeight,
                PropertyKind.WindowIcon,
                PropertyKind.WindowPosition,
                PropertyKind.WindowRestoreKey,
                PropertyKind.WindowZoomLevel,
                PropertyKind.DragFromPointer,
                PropertyKind.OnWindowCloseRequested,
                PropertyKind.OnWindowFocusChanged,
                PropertyKind.OnWindowMoved,
                PropertyKind.OnWindowDrag,
                PropertyKind.OnWindowUnavailable,
                PropertyKind.OnWindowClosed,
                -> widget == WidgetKind.Window

                // What a set of destinations becomes in a compact window, where the
                // application chose. Only a navigation has destinations to place.
                PropertyKind.CompactNavigation -> widget == WidgetKind.Navigation

                // The width below which a split pane shows one pane at a time.
                PropertyKind.CollapseBelow -> widget == WidgetKind.SplitPane

                // Where a plain scroll container comes to rest. The lazy containers scroll
                // by item through their own state and do not take it.
                PropertyKind.Snap -> widget == WidgetKind.ScrollRow || widget == WidgetKind.ScrollColumn

                // How a plain scroll container draws its scrollbar. The lazy containers
                // do not draw this bar.
                PropertyKind.ScrollbarWidth -> widget == WidgetKind.ScrollRow || widget == WidgetKind.ScrollColumn

                // The tallest a sheet grows. A dialog sizes itself to its content.
                PropertyKind.MaxHeightFraction -> widget == WidgetKind.Sheet

                // The presentation of a sheet: edge drawer or centered modal, and its max width.
                PropertyKind.Presentation,
                PropertyKind.MaxWidth,
                // Whether a bottom sheet draws its drag handle.
                PropertyKind.SheetHandle,
                // The heights a bottom sheet rests at, and whether a pull can close it.
                PropertyKind.SheetDetents,
                PropertyKind.SheetDragToDismiss,
                -> widget == WidgetKind.Sheet

                // Whether a text field rejects edits while keeping focus, selection and copy.
                PropertyKind.ReadOnly,
                // Whether it masks its text, and which soft keyboard it asks for.
                PropertyKind.TextFieldObscured,
                PropertyKind.TextFieldInputKind,
                // Whether it keeps character and paragraph formatting, and the two handlers
                // that hear the formatting at the selection and the document.
                PropertyKind.RichText,
                PropertyKind.OnTextFormat,
                PropertyKind.OnRichTextChanged,
                -> widget == WidgetKind.TextField

                // How a picture is laid into its box. An icon takes its design system's
                // optical size, so only an image has a box to lay it into.
                PropertyKind.ContentScale -> widget == WidgetKind.Image || widget == WidgetKind.VideoPlayer

                // Whether an animated picture plays, and the handler told that a picture could not
                // be drawn. Only an image has them.
                PropertyKind.ImagePlayback, PropertyKind.OnImageError -> widget == WidgetKind.Image

                // Whether a bar across the top of a screen draws the design system's
                // hairline separator underneath.
                PropertyKind.Separator -> widget == WidgetKind.TopAppBar

                // The text a menu entry shows for the key that does the same thing. Only a
                // button can be a menu item.
                PropertyKind.ShortcutLabel -> widget == WidgetKind.Button

                // The mark that makes a node a menu entry: a button is an item, a menu is a
                // submenu named by its first child.
                PropertyKind.MenuEntry -> widget == WidgetKind.Button || widget == WidgetKind.Menu

                // A property declared by an extension package belongs to the widget
                // that package declared it for.
                PropertyKind.Progress -> widget == WidgetKind.LinearProgressIndicator
            }
    }
}

/** How many commands a `WebView` that is not drawn yet holds for its view. */
internal const val MAX_PENDING_WEB_COMMANDS = 256

/** What runs in place of a script that could not be read: it ends its request with an error. */
private const val FAILED_SCRIPT = "throw new Error('the script could not be read')"

/** A web view property's value that cannot be used, said as a phrase, or null for a good one. */
internal fun webPropertyProblem(kind: PropertyKind, value: PropertyValue): String? = when (kind) {
    PropertyKind.WebDocumentStartScripts,
    PropertyKind.WebSchemes,
    PropertyKind.WebAllowedOrigins,
    -> {
        val bytes = (value as? PropertyValue.Bytes)?.value
        if (bytes != null && WebViewWire.decodeStringList(bytes) == null) {
            "a $kind list whose bytes are not a count and that many strings"
        } else {
            null
        }
    }
    PropertyKind.WebFileRoot -> {
        val root = (value as? PropertyValue.Text)?.value
        if (root != null && root.isNotEmpty() && !isAbsoluteFolder(root)) "the file root \"$root\", which is not an absolute path" else null
    }
    else -> null
}

/** Whether [path] is absolute: `/...`, a drive (`C:\\` or `C:/`), or a share (`\\\\server`). */
internal fun isAbsoluteFolder(path: String): Boolean =
    path.startsWith("/") ||
        path.startsWith("\\\\") ||
        (path.length >= 3 && path[0].isLetter() && path[1] == ':' && (path[2] == '\\' || path[2] == '/'))

/** `name\u0000value\u0000` pairs as a map; a later name wins. */
internal fun webHeaders(pairs: String): Map<String, String> {
    if (pairs.isEmpty()) return emptyMap()
    val parts = pairs.split('\u0000')
    val headers = LinkedHashMap<String, String>()
    var index = 0
    while (index + 1 < parts.size) {
        if (parts[index].isNotEmpty()) headers[parts[index]] = parts[index + 1]
        index += 2
    }
    return headers
}
