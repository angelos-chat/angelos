package tech.route.angelos.android.designsystem

import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.RowScope
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.LocalTextStyle
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Text
import androidx.compose.material3.TopAppBar
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.style.TextOverflow

/**
 * A top-level destination's screen: its title in a top app bar, above [content]. [titleStyle]
 * replaces the bar's own (a chat's long title shows more of itself in a smaller one).
 * [titleContent] can put a control in the same constrained title slot.
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun DestinationScaffold(
    title: String,
    navigationIcon: @Composable () -> Unit = {},
    actions: @Composable RowScope.() -> Unit = {},
    floatingActionButton: @Composable () -> Unit = {},
    bottomBar: @Composable () -> Unit = {},
    titleMaxLines: Int = Int.MAX_VALUE,
    titleStyle: TextStyle? = null,
    titleContent: (@Composable () -> Unit)? = null,
    content: @Composable (PaddingValues) -> Unit,
) {
    Scaffold(
        topBar = {
            TopAppBar(
                title = titleContent ?: {
                    Text(
                        title, maxLines = titleMaxLines, overflow = TextOverflow.Ellipsis,
                        style = titleStyle ?: LocalTextStyle.current,
                        modifier = Modifier.testTag("destination-title"),
                    )
                },
                navigationIcon = navigationIcon,
                actions = actions,
            )
        },
        bottomBar = bottomBar,
        floatingActionButton = floatingActionButton,
        content = content,
    )
}
