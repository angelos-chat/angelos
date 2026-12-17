package tech.route.angelos.android.model

import tech.route.angelos.android.core.TodoItem
import tech.route.angelos.android.core.TodoItemState
import tech.route.angelos.android.core.TodoListProgress
import tech.route.angelos.android.core.todoItemState
import tech.route.angelos.android.core.todoProgress
import org.junit.Assert.assertEquals
import org.junit.Test

/** The to-do card's header and rows come from the core (rule R6), as the panel reads them. */
class TodoPanelTest {
    private val todos = listOf(
        TodoItem("1", "Read the code", "completed"),
        TodoItem("2", "Write the tests", "in_progress"),
        TodoItem("3", "Ship it", "pending"),
        TodoItem("4", "Old idea", "cancelled"),
    )

    @Test
    fun theHeaderCountsCompletedOverAllAndNamesTheItemInProgress() {
        assertEquals(TodoListProgress(1u, 4u, 1u), todoProgress(todos))
        assertEquals(TodoListProgress(0u, 0u, null), todoProgress(emptyList()))
        assertEquals(TodoListProgress(2u, 2u, null), todoProgress(todos.take(1) + TodoItem("5", "Done too", "completed")))
    }

    @Test
    fun eachStatusHasItsRowStateAndAnUnknownOneReadsAsPending() {
        assertEquals(
            listOf(TodoItemState.COMPLETED, TodoItemState.IN_PROGRESS, TodoItemState.PENDING, TodoItemState.CANCELLED),
            todos.map { todoItemState(it.status) },
        )
        assertEquals(TodoItemState.PENDING, todoItemState("blocked"))
    }
}
