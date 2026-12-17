package tech.route.angelos.android.ui

import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.rotate
import androidx.compose.ui.platform.LocalLayoutDirection
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextDecoration
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.LayoutDirection
import androidx.compose.ui.unit.dp
import tech.route.angelos.android.R
import tech.route.angelos.android.core.TodoItem
import tech.route.angelos.android.core.TodoItemState
import tech.route.angelos.android.core.todoItemState
import tech.route.angelos.android.core.todoProgress
import tech.route.angelos.android.designsystem.BusyRing
import tech.route.angelos.android.designsystem.AngelosTheme
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.KeyboardArrowDown

/** The cards over the composer (README §2 "Over the composer"): processes, to-dos, the queue. */
internal val ComposerStackShape = RoundedCornerShape(16.dp)

/**
 * One card of the stack over the composer: SURFACE on a BORDER hairline, its header a 42-high row
 * (48 for a finger) with [leading], the [title], the MUTED [detail] and a chevron, [content] under it.
 */
@Composable
internal fun ComposerStackCard(
    modifier: Modifier = Modifier,
    shape: RoundedCornerShape = ComposerStackShape,
    onClick: () -> Unit,
    stateDescription: String? = null,
    headerTag: String? = null,
    header: @Composable RowScope.() -> Unit,
    content: @Composable () -> Unit = {},
) {
    val colors = AngelosTheme.colors
    Surface(
        shape = shape,
        color = colors.surface,
        border = BorderStroke(1.dp, colors.border),
        modifier = modifier.fillMaxWidth().padding(horizontal = 12.dp, vertical = 4.dp),
    ) {
        Column {
            Row(
                Modifier
                    .fillMaxWidth()
                    .heightIn(min = 48.dp)
                    .clickable(role = Role.Button, onClick = onClick)
                    .semantics(mergeDescendants = true) { if (stateDescription != null) this.stateDescription = stateDescription }
                    .then(if (headerTag != null) Modifier.testTag(headerTag) else Modifier)
                    .padding(horizontal = 14.dp, vertical = 9.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(10.dp),
                content = header,
            )
            content()
        }
    }
}

/**
 * The turn's to-dos over the composer (README §2): a checklist glyph, "To-dos 2/4" (core rule R6),
 * the item in progress in MUTED and a chevron, pointing up while folded. Folded by default; open,
 * the rows, at most 170 tall, scrolling. Nothing at all while the list is empty.
 */
@Composable
internal fun TodoPanel(todos: List<TodoItem>, modifier: Modifier = Modifier) {
    if (todos.isEmpty()) return
    var expanded by rememberSaveable { mutableStateOf(false) }
    val progress = remember(todos) { todoProgress(todos) }
    val colors = AngelosTheme.colors
    val open = stringResource(if (expanded) R.string.chat_section_expanded else R.string.chat_section_collapsed)
    val turn by animateFloatAsState(if (expanded) 0f else 180f, turnSpec(), label = "todo-chevron")
    ComposerStackCard(
        modifier = modifier.testTag("todo-panel"),
        onClick = { expanded = !expanded },
        stateDescription = open,
        headerTag = "todo-header",
        header = {
            Icon(painterResource(R.drawable.ic_mono_list), null, Modifier.size(16.dp), tint = colors.muted)
            Text(
                stringResource(R.string.chat_todos, progress.done.toInt(), progress.total.toInt()),
                style = MaterialTheme.typography.labelLarge.copy(fontFeatureSettings = "tnum"),
                color = colors.text,
                maxLines = 1,
            )
            Text(
                progress.current?.let { todos.getOrNull(it.toInt())?.content }.orEmpty(),
                Modifier.weight(1f),
                style = MaterialTheme.typography.labelLarge.copy(fontWeight = FontWeight.Normal),
                color = colors.muted,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
            Icon(Icons.Filled.KeyboardArrowDown, null, Modifier.size(18.dp).rotate(turn), tint = colors.faint)
        },
    ) {
        AnimatedVisibility(expanded, enter = springExpand(), exit = springCollapse()) {
            TodoRows(
                todos,
                Modifier
                    .heightIn(max = 170.dp)
                    .verticalScroll(rememberScrollState())
                    .padding(start = 14.dp, end = 14.dp, bottom = 12.dp),
            )
        }
    }
}

/**
 * A to-do row (README §2, core rule R6): done, a MUTED check circle and struck through; in
 * progress, a 12 ring turning and TEXT; pending, a FAINT hollow circle; cancelled, an × and struck
 * through.
 */
@Composable
internal fun TodoRow(todo: TodoItem) {
    val state = todoItemState(todo.status)
    val label = stringResource(
        when (state) {
            TodoItemState.COMPLETED -> R.string.chat_todo_completed
            TodoItemState.IN_PROGRESS -> R.string.chat_todo_in_progress
            TodoItemState.CANCELLED -> R.string.chat_todo_cancelled
            TodoItemState.PENDING -> R.string.chat_todo_pending
        },
    )
    val colors = AngelosTheme.colors
    val closed = state == TodoItemState.COMPLETED || state == TodoItemState.CANCELLED
    Row(
        Modifier.fillMaxWidth().testTag("todo-row"),
        verticalAlignment = Alignment.Top,
        horizontalArrangement = Arrangement.spacedBy(9.dp),
    ) {
        Box(Modifier.size(width = 16.dp, height = 20.dp).semantics { contentDescription = label }, contentAlignment = Alignment.Center) {
            when (state) {
                TodoItemState.COMPLETED -> Icon(painterResource(R.drawable.ic_mono_check_circle), null, Modifier.size(15.dp), tint = colors.muted)
                TodoItemState.IN_PROGRESS -> BusyRing(size = 12.dp)
                TodoItemState.CANCELLED -> Icon(painterResource(R.drawable.ic_mono_x_circle), null, Modifier.size(15.dp), tint = colors.muted)
                TodoItemState.PENDING -> Box(Modifier.size(12.dp).border(1.5.dp, colors.faint, CircleShape))
            }
        }
        Text(
            todo.content,
            Modifier.weight(1f),
            style = MaterialTheme.typography.labelLarge.copy(fontWeight = FontWeight.Normal),
            color = if (state == TodoItemState.IN_PROGRESS) colors.text else colors.muted,
            textDecoration = if (closed) TextDecoration.LineThrough else null,
        )
    }
}
