package app.nainote.feature.ink

import androidx.compose.foundation.Canvas
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.drawscope.Stroke as Outline
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clipToBounds
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.graphics.luminance
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp

@Composable
internal fun InkToolbar(
    tools: InkTools,
    palette: InkPalette,
    session: InkSession,
    onHistory: (String?, String) -> Unit,
    select: (InkTools) -> Unit,
    pageBusy: Boolean = false,
    pagesOpen: Boolean = false,
    onAddPage: (() -> Unit)? = null,
    onManagePages: (() -> Unit)? = null,
) {
    val brush = tools.brush
    val color = Color(palette[brush.slot])
    val locked = pageBusy || session.editing || session.busy || session.paused
    BoxWithConstraints(Modifier.fillMaxWidth()) {
        // Match the unzoomed reader column, including its horizontal page margins.
        val pageWidth = (maxWidth - 32.dp).coerceIn(1.dp, 760.dp)
        Row(Modifier.horizontalScroll(rememberScrollState()).padding(horizontal = 12.dp),
            verticalAlignment = Alignment.CenterVertically) {
            TextButton(enabled = !pageBusy && session.canUndo, onClick = {
                session.undo { onHistory(it, "已撤销") }
            }) { Text("撤销") }
            TextButton(enabled = !pageBusy && session.canRedo, onClick = {
                session.redo { onHistory(it, "已重做") }
            }) { Text("重做") }
            DividerMark()
            ToolChip("压感笔", tools.pressurePen, { select(tools.copy(eraser = null, highlighter = false)) }) {
                SizeControl("笔刷粗细", brush.width, Brush.WIDTHS, "%.2f×".format(brush.width),
                    { select(tools.copy(brush = brush.copy(width = it))) }) {
                    val contrast = color.alpha < 1f || color.luminance() > .75f
                    Canvas(Modifier.fillMaxSize().clipToBounds().drawBehind { if (contrast) checkerboard() }
                        .alpha(color.alpha).semantics { contentDescription = "原比例压感预览" }) {
                        val count = 96
                        for (i in 1..count) {
                            val t = i.toFloat() / count
                            val pressure = 1f - kotlin.math.abs(2f * t - 1f)
                            drawLine(color.copy(alpha = 1f), Offset(size.width * (i - 1) / count, center.y),
                                Offset(size.width * t, center.y), pageWidth.toPx() * brush.diameter(pressure), StrokeCap.Round)
                        }
                    }
                }
            }
            Spacer(Modifier.width(6.dp))
            FilterChip(selected = tools.highlighter && !tools.erasing,
                onClick = { select(tools.copy(highlighter = true, eraser = null)) }, label = { Text("荧光笔") })
            Spacer(Modifier.width(6.dp))
            for (mode in Eraser.entries) ToolChip(mode.label, tools.eraser == mode, { select(tools.copy(eraser = mode)) }) {
                val diameter = tools.eraserDiameterDp
                SizeControl("橡皮擦直径", diameter, InkTools.DIAMETERS, "%.1f dp".format(diameter),
                    { select(tools.copy(eraserDiameterDp = it)) }) {
                    val color = MaterialTheme.colorScheme.primary
                    Canvas(Modifier.fillMaxSize().semantics { contentDescription = "擦除范围预览" }) {
                        val radius = diameter.dp.toPx() / 2
                        drawCircle(color.copy(alpha = .12f), radius)
                        drawCircle(color, radius, style = Outline(2.dp.toPx()))
                    }
                }
            }
            if (tools.erasing) {
                Spacer(Modifier.width(6.dp))
                FilterChip(selected = tools.highlighterOnly,
                    onClick = { select(tools.copy(highlighterOnly = !tools.highlighterOnly)) },
                    label = { Text("仅荧光笔") })
            }
            DividerMark()
            ColorSlots(palette, if (tools.pressurePen) brush.slot else null) { slot ->
                select(tools.copy(brush = brush.copy(slot = slot), eraser = null, highlighter = false))
            }
            if (onAddPage != null || onManagePages != null) {
                DividerMark()
                if (onAddPage != null) {
                    TextButton(enabled = !locked, onClick = onAddPage) { Text("添加页面") }
                }
                if (onManagePages != null) {
                    FilterChip(
                        selected = pagesOpen,
                        enabled = !session.editing,
                        onClick = onManagePages,
                        label = { Text("页面") },
                    )
                }
            }
        }
    }
}

@Composable
private fun ToolChip(label: String, selected: Boolean, select: () -> Unit, content: @Composable () -> Unit) {
    var expanded by remember { mutableStateOf(false) }
    Box {
        FilterChip(selected, { if (selected) expanded = true else select() }, { Text(label) })
        DropdownMenu(expanded, { expanded = false }, Modifier.width(288.dp)) {
            content()
            TextButton(onClick = { expanded = false }, modifier = Modifier.align(Alignment.End)) { Text("完成") }
        }
    }
}

@Composable
private fun SizeControl(label: String, value: Float, range: ClosedFloatingPointRange<Float>,
                        display: String, change: (Float) -> Unit, preview: @Composable () -> Unit) {
    Column(Modifier.fillMaxWidth().padding(horizontal = 20.dp)) {
        Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.SpaceBetween) {
            Text(label)
            Text(display, color = MaterialTheme.colorScheme.primary)
        }
        Box(Modifier.fillMaxWidth().height(72.dp).padding(horizontal = 12.dp)) { preview() }
        val state = remember(range) { SliderState(value, trackRange = range) }
        state.value = value
        Slider(state, change, Modifier.semantics { contentDescription = label })
    }
}

@Composable
private fun DividerMark() = VerticalDivider(Modifier.padding(horizontal = 8.dp).height(22.dp))
