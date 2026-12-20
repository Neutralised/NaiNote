package app.nainote.feature.ink

import androidx.compose.foundation.Canvas
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.drawscope.Stroke as Outline
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp

@Composable
fun InkToolbar(tools: InkTools, session: InkSession, onHistory: (String, String) -> Unit, select: (InkTools) -> Unit) {
    val brush = tools.brush
    BoxWithConstraints(Modifier.fillMaxWidth()) {
        // Match the unzoomed reader column, including its horizontal page margins.
        val pageWidth = (maxWidth - 32.dp).coerceIn(1.dp, 760.dp)
        Row(Modifier.horizontalScroll(rememberScrollState()).padding(horizontal = 12.dp),
            verticalAlignment = Alignment.CenterVertically) {
            TextButton(enabled = session.canUndo, onClick = {
                session.undo()?.let { onHistory(it, "已撤销") }
            }) { Text("撤销") }
            TextButton(enabled = session.canRedo, onClick = {
                session.redo()?.let { onHistory(it, "已重做") }
            }) { Text("重做") }
            DividerMark()
            ToolChip("压感笔", !tools.erasing, { select(tools.copy(eraser = null)) }) {
                SizeControl("笔刷粗细", brush.width, Brush.WIDTHS, "%.2f×".format(brush.width),
                    { select(tools.copy(brush = brush.copy(width = it))) }) {
                    Canvas(Modifier.fillMaxSize().semantics { contentDescription = "原比例压感预览" }) {
                        val count = 96
                        for (i in 1..count) {
                            val t = i.toFloat() / count
                            val pressure = 1f - kotlin.math.abs(2f * t - 1f)
                            drawLine(Color(brush.color.argb), Offset(size.width * (i - 1) / count, center.y),
                                Offset(size.width * t, center.y), pageWidth.toPx() * brush.diameter(pressure), StrokeCap.Round)
                        }
                    }
                }
            }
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
            DividerMark()
            for (color in InkColor.entries) {
                val selected = color == brush.color
                Box(Modifier.size(48.dp).semantics { contentDescription = color.label }
                    .selectable(selected, role = Role.RadioButton) { select(tools.copy(brush = brush.copy(color = color), eraser = null)) },
                    contentAlignment = Alignment.Center) {
                    val ring = if (selected) Modifier.border(2.dp, Color(color.argb), CircleShape) else Modifier
                    Box(ring.padding(5.dp).size(22.dp).background(Color(color.argb), CircleShape))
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
