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
    updatePreset: (BrushPresetId, (Brush) -> Brush) -> Unit,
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
            for (presetId in BrushPresetId.entries) {
                val preset = tools.presets.getValue(presetId)
                val presetColor = Color(preset.color(palette))
                ToolChip(
                    label = presetId.label,
                    selected = tools.activeBrush && tools.activePreset == presetId,
                    select = { select(tools.copy(activePreset = presetId, eraser = null, lasso = false)) },
                    onReset = { updatePreset(presetId) { Brush.defaultFor(presetId) } },
                ) {
                    SizeControl("笔刷粗细", preset.width, Brush.WIDTHS, "%.2f×".format(preset.width),
                        { w -> updatePreset(presetId) { it.copy(width = w) } }) {
                        val contrast = presetColor.alpha < 1f || presetColor.luminance() > .75f
                        Canvas(Modifier.fillMaxSize().clipToBounds().drawBehind { if (contrast) checkerboard() }
                            .alpha(presetColor.alpha).semantics { contentDescription = "原比例压感预览" }) {
                            val count = 96
                            for (i in 1..count) {
                                val t = i.toFloat() / count
                                val pressure = 1f - kotlin.math.abs(2f * t - 1f)
                                drawLine(presetColor.copy(alpha = 1f), Offset(size.width * (i - 1) / count, center.y),
                                    Offset(size.width * t, center.y), pageWidth.toPx() * preset.diameter(pressure), StrokeCap.Round)
                            }
                        }
                    }
                    Row(Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 2.dp),
                        verticalAlignment = Alignment.CenterVertically) {
                        Text("启用压感", Modifier.weight(1f), style = MaterialTheme.typography.bodyMedium)
                        Switch(checked = preset.pressure,
                            modifier = Modifier.semantics { contentDescription = "启用压感" },
                            onCheckedChange = { enabled -> updatePreset(presetId) { it.copy(pressure = enabled) } })
                    }
                    Row(Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 2.dp),
                        verticalAlignment = Alignment.CenterVertically) {
                        Text("正片叠底", Modifier.weight(1f), style = MaterialTheme.typography.bodyMedium)
                        Switch(checked = preset.multiply,
                            modifier = Modifier.semantics { contentDescription = "正片叠底" },
                            onCheckedChange = { enabled -> updatePreset(presetId) { it.copy(multiply = enabled) } })
                    }
                }
                Spacer(Modifier.width(6.dp))
            }
            for (mode in Eraser.entries) {
                ToolChip(mode.label, tools.eraser == mode, { select(tools.copy(eraser = mode, lasso = false)) }) {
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
                Spacer(Modifier.width(6.dp))
            }
            FilterChip(
                selected = tools.lasso,
                onClick = { select(tools.copy(lasso = true, eraser = null)) },
                label = { Text("套索") },
            )
            Spacer(Modifier.width(6.dp))
            if (tools.erasing) {
                for (filter in EraseFilter.entries) {
                    FilterChip(
                        selected = tools.eraseFilter == filter,
                        onClick = { select(tools.copy(eraseFilter = filter)) },
                        label = { Text(filter.label) },
                    )
                    Spacer(Modifier.width(4.dp))
                }
            }
            DividerMark()
            ColorSlots(palette, if (tools.activeBrush) brush.slot else null) { slot ->
                updatePreset(tools.activePreset) { it.copy(slot = slot) }
                select(tools.copy(eraser = null, lasso = false))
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
private fun ToolChip(
    label: String,
    selected: Boolean,
    select: () -> Unit,
    onReset: (() -> Unit)? = null,
    content: @Composable () -> Unit,
) {
    var expanded by remember { mutableStateOf(false) }
    Box {
        FilterChip(selected, { if (selected) expanded = true else select() }, { Text(label) })
        DropdownMenu(expanded, { expanded = false }, Modifier.width(288.dp)) {
            content()
            Row(Modifier.fillMaxWidth().padding(horizontal = 8.dp), horizontalArrangement = Arrangement.SpaceBetween) {
                if (onReset != null) TextButton(onClick = onReset) { Text("恢复默认") }
                else Spacer(Modifier.width(1.dp))
                TextButton(onClick = { expanded = false }) { Text("完成") }
            }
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
