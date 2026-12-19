package com.thuongtin.gemvoice.ui

import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxScope
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.WindowInsetsSides
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.only
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.material3.BottomSheetDefaults
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.rememberModalBottomSheetState
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.input.nestedscroll.NestedScrollConnection
import androidx.compose.ui.input.nestedscroll.NestedScrollSource
import androidx.compose.ui.unit.Velocity
import androidx.compose.ui.unit.dp

/**
 * Absorbs leftover vertical scroll and fling at the ends of an inner scrollable inside a
 * `ModalBottomSheet`, so the sheet does not bounce when scrolling or when the IME opens.
 */
object KeepSheetAtEnd : NestedScrollConnection {
    override fun onPostScroll(consumed: Offset, available: Offset, source: NestedScrollSource): Offset = Offset(0f, available.y)

    override suspend fun onPostFling(consumed: Velocity, available: Velocity): Velocity = Velocity(0f, available.y)
}

/**
 * The shared anti-jump `ModalBottomSheet`:
 * 1. `contentWindowInsets` is the bottom safe area only (never the top).
 * 2. `statusBarsPadding().padding(top = 12.dp)` on the sheet itself, outside its anchors.
 * 3. Content wraps its height; a full sheet would use `fillMaxHeight()`, never a fraction.
 * 4. `skipPartiallyExpanded = true`.
 * Callers do not add `navigationBarsPadding()` inside and attach [KeepSheetAtEnd] to scrollables.
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun AppModalBottomSheet(
    onDismissRequest: () -> Unit,
    modifier: Modifier = Modifier,
    content: @Composable BoxScope.() -> Unit,
) {
    ModalBottomSheet(
        onDismissRequest = onDismissRequest,
        sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true),
        containerColor = Palette.panel,
        dragHandle = { BottomSheetDefaults.DragHandle() },
        contentWindowInsets = { WindowInsets.safeDrawing.only(WindowInsetsSides.Bottom) },
        modifier = modifier.statusBarsPadding().padding(top = 12.dp),
    ) {
        Box(modifier = Modifier.fillMaxWidth(), content = content)
    }
}
