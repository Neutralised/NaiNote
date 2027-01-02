package app.nainote.feature.ink

import android.content.Context
import android.content.SharedPreferences
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.DropdownMenu
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.*
import androidx.compose.ui.unit.dp
import androidx.core.content.edit

/** Slots are device preferences. Strokes keep the resolved ARGB value at pen-down. */
internal class InkPalette(private val prefs: SharedPreferences) {
    private var colors by mutableStateOf(load())
    private fun load() = ColorSlot.entries.associateWith { slot ->
        prefs.getInt(slot.name, slot.argb)
    }
    operator fun get(slot: ColorSlot) = colors.getValue(slot)
    fun save(slot: ColorSlot, color: Int) {
        require(color ushr 24 != 0)
        prefs.edit { putInt(slot.name, color) }
    }
    val listener = SharedPreferences.OnSharedPreferenceChangeListener { _, _ -> colors = load() }
}

internal class InkPresetStore(private val prefs: SharedPreferences) {
    fun load(): Map<BrushPresetId, Brush> = BrushPresetId.entries.associateWith { id ->
        val def = Brush.defaultFor(id)
        val key = id.name
        val width = prefs.getFloat("${key}_width", def.width).takeIf { it in Brush.WIDTHS } ?: def.width
        val pressure = prefs.getBoolean("${key}_pressure", def.pressure)
        val multiply = prefs.getBoolean("${key}_multiply", def.multiply)
        val slotName = prefs.getString("${key}_slot", if (def.slot == null) "" else def.slot.name)
        val slot = if (slotName.isNullOrEmpty()) null else ColorSlot.entries.find { it.name == slotName } ?: def.slot
        val customColor = prefs.getInt("${key}_color", def.customColor).takeIf { it ushr 24 != 0 } ?: def.customColor
        Brush(slot, width, pressure, multiply, customColor)
    }

    fun save(id: BrushPresetId, brush: Brush) {
        val key = id.name
        prefs.edit {
            putFloat("${key}_width", brush.width)
            putBoolean("${key}_pressure", brush.pressure)
            putBoolean("${key}_multiply", brush.multiply)
            putString("${key}_slot", brush.slot?.name.orEmpty())
            putInt("${key}_color", brush.customColor)
        }
    }
}

@Composable
internal fun rememberInkPresets(): InkPresetStore {
    val app = LocalContext.current.applicationContext
    val prefs = remember(app) { app.getSharedPreferences("ink_presets", Context.MODE_PRIVATE) }
    return remember(prefs) { InkPresetStore(prefs) }
}

@Composable
internal fun rememberInkPalette(): InkPalette {
    val app = LocalContext.current.applicationContext
    val prefs = remember(app) { app.getSharedPreferences("ink_palette", Context.MODE_PRIVATE) }
    val palette = remember(prefs) { InkPalette(prefs) }
    DisposableEffect(palette) {
        prefs.registerOnSharedPreferenceChangeListener(palette.listener)
        onDispose { prefs.unregisterOnSharedPreferenceChangeListener(palette.listener) }
    }
    return palette
}

@Composable
internal fun ColorSlots(palette: InkPalette, selected: ColorSlot?, select: (ColorSlot) -> Unit) {
    var editing by rememberSaveable { mutableStateOf<ColorSlot?>(null) }
    val shape = RoundedCornerShape(7.dp)
    for (slot in ColorSlot.entries) {
        val value = palette[slot]
        val active = selected == slot
        val name = if (value == slot.argb) slot.label else "色位 ${slot.ordinal + 1} · #%08X".format(value)
        Box(Modifier.size(48.dp).semantics {
            contentDescription = name
            if (active) stateDescription = "再次点击调色"
        }.selectable(active, role = Role.RadioButton) {
            if (active) editing = slot else select(slot)
        }, contentAlignment = Alignment.Center) {
            Canvas(Modifier.size(28.dp).clip(shape).border(1.dp, Color(0x24000000), shape)) {
                if (value ushr 24 < 255) checkerboard()
                drawRect(Color(value))
                if (active) {
                    fun arrow(color: Color, width: Float, dy: Float) {
                        val tip = center + Offset(0f, 3.dp.toPx() + dy)
                        for (sign in -1..1 step 2) drawLine(color, tip,
                            tip + Offset(sign * 5.dp.toPx(), -5.dp.toPx()), width, StrokeCap.Round)
                    }
                    arrow(Color(0x52000000), 5.dp.toPx(), .8.dp.toPx())
                    arrow(Color(0x64000000), 3.5.dp.toPx(), .5.dp.toPx())
                    arrow(Color.White, 2.5.dp.toPx(), 0f)
                }
            }
            DropdownMenu(editing == slot, { editing = null }, Modifier.width(304.dp)) {
                ColorPicker(value, cancel = { editing = null }) { color ->
                    palette.save(slot, color)
                    editing = null
                }
            }
        }
    }
}
