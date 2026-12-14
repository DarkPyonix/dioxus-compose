// The pure Compose baseline for the frame-time comparison of a width transition: the page of
// `fr34_html_frame/ticked_width_transition_300_rows` (dioxus-compose/benches/html_frame.rs)
// written directly in Compose, in the same Kotlin/Native AppKit window the compose-rust
// macOS renderer draws in, with the bar's width animated by Compose.
//
// Every frame stamps the monotonic clock inside `withFrameNanos`, which is where the
// renderer calls the dioxus-compose Host for its frame, so both apps stamp the same moment
// of the frame. After NFR9_WARMUP frames the next NFR9_FRAMES intervals are summarised,
// with the process CPU time and the UI thread's CPU time over the same frames, written as
// JSON to NFR9_OUT (stdout when unset), and the process exits. Frames are paced by the same
// 60 Hz run loop turn the renderer uses, so NFR9_TURN_HZ (default 60) is the expected period.

import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.LinearEasing
import androidx.compose.animation.core.tween
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.BasicText
import androidx.compose.foundation.verticalScroll
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.remember
import androidx.compose.runtime.withFrameNanos
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlin.math.roundToLong
import kotlin.time.TimeSource
import kotlinx.cinterop.toKString
import org.thisisthepy.compose.window.macos.MacosWindow
import platform.AppKit.NSApplication
import platform.AppKit.NSApplicationActivationPolicy
import platform.Foundation.NSOperationQueue
import platform.Foundation.NSRunLoop
import platform.Foundation.NSRunLoopCommonModes
import platform.Foundation.NSTimer
import platform.posix.CLOCK_PROCESS_CPUTIME_ID
import platform.posix.CLOCK_THREAD_CPUTIME_ID
import platform.posix.clock_gettime_nsec_np
import platform.posix.exit
import platform.posix.fclose
import platform.posix.fopen
import platform.posix.fputs
import platform.posix.getenv

private const val ROWS = 300
private const val WINDOW_WIDTH = 400
private const val WINDOW_HEIGHT = 800

private val ROW_BACKGROUND = Color(30, 30, 30)
private val METER = Color(200, 0, 0)
private val BESIDE = Color(0, 128, 0)

private fun env(name: String): String? = getenv(name)?.toKString()

private fun envInt(name: String, default: Int): Int =
    env(name)?.let { it.toIntOrNull() ?: fail("$name is `$it`; expected a whole number") } ?: default

private fun envDouble(name: String, default: Double): Double =
    env(name)?.let { it.toDoubleOrNull() ?: fail("$name is `$it`; expected a number") } ?: default

private fun fail(message: String): Nothing {
    println("nfr9: $message")
    exit(2)
    throw IllegalStateException(message)
}

private val warmup = envInt("NFR9_WARMUP", 120)
private val frames = envInt("NFR9_FRAMES", 1800)
private val turnHz = envDouble("NFR9_TURN_HZ", 60.0)
private val displayHz = envDouble("NFR9_DISPLAY_HZ", 0.0)

/**
 * How frames are asked for. `renderer` (the default) asks the way the compose-rust macOS
 * renderer asks for every frame the Host requests: besides the 60 Hz turn, each request is
 * turned into `window.requestFrame()` (`needsDisplay`) on the main queue, so AppKit's display
 * pass draws a frame too (the FrameRequests collector in MacosRenderer.kt). `turn` relies on
 * the 60 Hz turn alone, which the dioxus app cannot do.
 */
private val pacing = env("NFR9_PACING") ?: "renderer"

/** The one window, for the `renderer` pacing's requests. */
private var theWindow: MacosWindow? = null

/** Nanoseconds of CPU time spent by the whole process. */
private fun processCpuNanos(): Long = clock_gettime_nsec_np(CLOCK_PROCESS_CPUTIME_ID.toUInt()).toLong()

/** Nanoseconds of CPU time spent by the calling thread: here always the UI (main) thread. */
private fun threadCpuNanos(): Long = clock_gettime_nsec_np(CLOCK_THREAD_CPUTIME_ID.toUInt()).toLong()

fun main() {
    val application = NSApplication.sharedApplication()
    // An executable outside a bundle is not put in front or given the keyboard unless it
    // says it is a regular application, as the renderer does before its first window.
    application.setActivationPolicy(NSApplicationActivationPolicy.NSApplicationActivationPolicyRegular)
    if (pacing != "renderer" && pacing != "turn") fail("NFR9_PACING is `$pacing`; expected `renderer` or `turn`")
    val window = MacosWindow(
        name = "Width transition: Compose",
        width = WINDOW_WIDTH,
        height = WINDOW_HEIGHT,
    )
    theWindow = window
    @Suppress("DEPRECATION")
    window.setContent { Page() }
    // The fork's window runs the scene's coroutines only inside a frame and draws only when
    // asked, so without a turn nothing ever draws again after the first frame. The renderer
    // asks with a 60 Hz NSTimer on the main run loop (startSingleWindowTurns in compose-rust's
    // MacosRenderer.kt); the baseline asks the same way, so both are paced alike.
    // The same call, guard and interval as startSingleWindowTurns: one `pumpHost` per turn,
    // which draws a frame when one is due.
    var turning = false
    val turns = NSTimer.timerWithTimeInterval(interval = 1.0 / 60.0, repeats = true) { _: NSTimer? ->
        if (!turning) {
            turning = true
            try {
                window.pumpHost(0L)
            } finally {
                turning = false
            }
        }
    }
    NSRunLoop.mainRunLoop.addTimer(turns, forMode = NSRunLoopCommonModes)
    application.activateIgnoringOtherApps(true)
    application.run()
}

@Composable
private fun Page() {
    FrameRecorder()
    // The page's canvas: the window itself is not opaque.
    Column(Modifier.fillMaxSize().background(Color.White).verticalScroll(rememberScrollState())) {
        MeterRow()
        Rows()
    }
}

/** `#meter-row`: the bar whose width moves, and the box it pushes along. */
@Composable
private fun MeterRow() {
    val width = remember { Animatable(100f) }
    LaunchedEffect(Unit) {
        // `transition: width 1s linear`, sent the other way each time it ends.
        while (true) {
            width.animateTo(300f, tween(durationMillis = 1000, easing = LinearEasing))
            width.animateTo(100f, tween(durationMillis = 1000, easing = LinearEasing))
        }
    }
    Row(Modifier.height(20.dp)) {
        Box(Modifier.width(width.value.dp).height(20.dp).background(METER))
        Box(Modifier.width(20.dp).height(20.dp).background(BESIDE))
    }
}

/** `#list`: 300 rows, 20px tall, 8px of padding each side, in a 400px column. */
@Composable
private fun Rows() {
    val text = remember { TextStyle(color = Color.Black, fontSize = 16.sp) }
    Column(Modifier.width(400.dp)) {
        for (index in 0 until ROWS) {
            Box(Modifier.fillMaxWidth().height(20.dp).background(ROW_BACKGROUND).padding(horizontal = 8.dp)) {
                BasicText("Row $index", style = text)
            }
        }
    }
}

@Composable
private fun FrameRecorder() {
    LaunchedEffect(Unit) {
        val start = TimeSource.Monotonic.markNow()
        // warmup + frames + 1 stamps make `frames` intervals after the warm-up.
        val stamps = LongArray(warmup + frames + 1)
        var count = 0
        var processAtWarmup = 0L
        var threadAtWarmup = 0L
        while (count < stamps.size) {
            withFrameNanos {
                stamps[count] = start.elapsedNow().inWholeNanoseconds
                count += 1
                // The Host asks for its next frame after this one, from outside the frame; the
                // renderer answers with a redraw posted to the main queue. The same here.
                if (pacing == "renderer") {
                    NSOperationQueue.mainQueue.addOperationWithBlock { theWindow?.requestFrame() }
                }
                // The first measured frame, the one after the warm-up: where the dioxus app
                // reads its CPU clocks too.
                if (count == warmup + 1) {
                    processAtWarmup = processCpuNanos()
                    threadAtWarmup = threadCpuNanos()
                }
            }
        }
        // Read inside the frame of the last stamp's turn, as the dioxus app does.
        finish(stamps, processCpuNanos() - processAtWarmup, threadCpuNanos() - threadAtWarmup)
    }
}

private fun percentile(sorted: LongArray, percent: Int): Long {
    // Nearest rank, as the bench's p99 is taken.
    val rank = maxOf(1, (sorted.size * percent + 99) / 100)
    return sorted[rank - 1]
}

private fun ms(nanos: Long): String = fixed(nanos / 1_000_000.0, 4)

private fun fixed(value: Double, places: Int): String {
    var scale = 1L
    repeat(places) { scale *= 10 }
    val scaled = (value * scale).roundToLong()
    val whole = scaled / scale
    val fraction = (scaled % scale).toString().padStart(places, '0')
    return "$whole.$fraction"
}

private fun finish(stamps: LongArray, processCpu: Long, threadCpu: Long) {
    val measured = stamps.copyOfRange(warmup, stamps.size)
    val intervals = LongArray(measured.size - 1) { measured[it + 1] - measured[it] }
    val period = 1_000_000_000.0 / turnHz
    // An interval of k turns means k - 1 turns went by with no frame.
    val missed = intervals.sumOf { maxOf(0L, (it / period).roundToLong() - 1) }
    val longFrames = intervals.count { it > period * 1.5 }
    val total = intervals.sum()
    val mean = total.toDouble() / intervals.size
    intervals.sort()
    val json = buildString {
        append("{\n")
        append("\"app\": \"compose\",\n")
        append("\"mode\": \"animatable\",\n")
        append("\"pacing\": \"$pacing\",\n")
        append("\"window_width\": $WINDOW_WIDTH,\n")
        append("\"window_height\": $WINDOW_HEIGHT,\n")
        append("\"rows\": $ROWS,\n")
        append("\"warmup_frames\": $warmup,\n")
        append("\"frames\": ${intervals.size},\n")
        append("\"turn_hz\": $turnHz,\n")
        append("\"display_hz\": $displayHz,\n")
        append("\"mean_ms\": ${fixed(mean / 1_000_000.0, 4)},\n")
        append("\"p50_ms\": ${ms(percentile(intervals, 50))},\n")
        append("\"p95_ms\": ${ms(percentile(intervals, 95))},\n")
        append("\"p99_ms\": ${ms(percentile(intervals, 99))},\n")
        append("\"max_ms\": ${ms(intervals.last())},\n")
        append("\"missed_turns\": $missed,\n")
        append("\"long_frames\": $longFrames,\n")
        append("\"process_cpu_ms_per_frame\": ${fixed(processCpu / 1_000_000.0 / intervals.size, 4)},\n")
        append("\"ui_thread_cpu_ms_per_frame\": ${fixed(threadCpu / 1_000_000.0 / intervals.size, 4)},\n")
        append("\"process_cpu_ms\": ${fixed(processCpu / 1_000_000.0, 3)},\n")
        append("\"ui_thread_cpu_ms\": ${fixed(threadCpu / 1_000_000.0, 3)},\n")
        val seconds = total / 1e9
        append("\"frames_per_second\": ${fixed(intervals.size / seconds, 2)},\n")
        append("\"process_cpu_ms_per_second\": ${fixed(processCpu / 1_000_000.0 / seconds, 3)},\n")
        append("\"ui_thread_cpu_ms_per_second\": ${fixed(threadCpu / 1_000_000.0 / seconds, 3)},\n")
        append("\"measured_seconds\": ${fixed(seconds, 3)}\n")
        append("}\n")
    }
    val path = env("NFR9_OUT")
    if (path == null) {
        print(json)
    } else {
        val file = fopen(path, "w") ?: fail("could not write $path")
        fputs(json, file)
        fclose(file)
        println("nfr9: wrote $path")
    }
    exit(0)
}
