package tech.route.angelos.android.model

import tech.route.angelos.android.core.CuratorStatus
import kotlin.coroutines.cancellation.CancellationException
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update

/** Settings ▸ Memory & curator's skill curator (once the Command Center's Curator tab). */
data class SettingsCuratorState(
    val status: LoadState<CuratorStatus>? = null,
    val busy: Boolean = false,
    val notice: String? = null,
)

/**
 * The skill curator of the Settings scope's gateway profile: its status, pause/resume and a run
 * now. As every pane, a read or write answers only while the scope it started under holds.
 */
class SettingsCuratorController internal constructor(private val settings: SettingsController) {
    private val client get() = settings.client
    private val _state = MutableStateFlow(SettingsCuratorState())
    val state: StateFlow<SettingsCuratorState> = _state.asStateFlow()

    internal fun clearForScopeSwitch() {
        _state.value = SettingsCuratorState()
    }

    suspend fun load(force: Boolean = false) {
        if (!force && _state.value.status is LoadState.Loaded) return
        val scope = settings.ensureScope() ?: run {
            _state.update { it.copy(status = LoadState.Failed("Select a gateway profile to see its curator.")) }
            return
        }
        val generation = settings.tasks.generation
        _state.update { it.copy(status = LoadState.Loading) }
        val result = try {
            LoadState.Loaded(client.curatorStatus(scope.gatewayId, scope.profile))
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            LoadState.Failed(e.chatMessage())
        }
        if (settings.stillScoped(scope, generation)) _state.update { it.copy(status = result) }
    }

    fun launchLoad(force: Boolean = false) = settings.launch { load(force) }

    suspend fun setPaused(paused: Boolean) =
        write({ client.curatorSetPaused(it.gatewayId, it.profile, paused) }) { s, actual ->
            s.copy(
                status = s.status?.value?.let { LoadState.Loaded(it.copy(paused = actual)) } ?: s.status,
                notice = if (actual) "Memory curator paused." else "Memory curator resumed.",
            )
        }

    fun launchSetPaused(paused: Boolean) = settings.launch { setPaused(paused) }

    suspend fun run() =
        write({ client.curatorRun(it.gatewayId, it.profile) }) { s, outcome ->
            s.copy(notice = outcome.pid?.let { "Started curator run (PID $it)." } ?: "Started curator run.")
        }

    fun launchRun() = settings.launch { run() }

    /**
     * A curator write to the scope it was asked for ([SettingsController.writeScope]), never another.
     * Its answer, its error and the end of its busy state apply only while that scope holds: after a
     * switch the state is the new scope's, whose own write may be under way.
     */
    private suspend fun <T> write(
        call: suspend (ProfileScope) -> T,
        apply: (SettingsCuratorState, T) -> SettingsCuratorState,
    ) {
        if (_state.value.busy) return
        val scope = settings.writeScope() ?: run {
            _state.update { it.copy(notice = SettingsController.WRITE_SCOPE_LOST) }
            return
        }
        val generation = settings.tasks.generation
        _state.update { it.copy(busy = true) }
        try {
            val result = call(scope)
            if (settings.stillScoped(scope, generation)) _state.update { apply(it, result) }
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            if (settings.stillScoped(scope, generation)) _state.update { it.copy(notice = e.chatMessage()) }
        } finally {
            if (settings.stillScoped(scope, generation)) _state.update { it.copy(busy = false) }
        }
    }
}
