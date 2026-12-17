package tech.route.angelos.android.model

import tech.route.angelos.android.core.ProfileListEntry
import tech.route.angelos.android.core.ProfileRestCreateRequest
import tech.route.angelos.android.core.isValidProfileSlug
import kotlin.coroutines.cancellation.CancellationException
import kotlinx.coroutines.async
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update

/** The New Profile form (`AdminProfileDraft`, `create-profile-dialog.tsx`). */
data class ProfileCreateDraft(
    val name: String = "",
    /** The profile to copy from; `null` leaves the choice to the gateway. */
    val cloneFrom: String? = null,
    /** Copy that profile's configuration (the core's default, `clone_config`). */
    val cloneConfig: Boolean = true,
    val provider: String = "",
    val model: String = "",
    val soul: String = "",
    val noAlias: Boolean = false,
) {
    val trimmedName: String get() = name.trim()

    /** Why the name can't be used yet, or `null` once it can (the UI words each). */
    val nameProblem: NameProblem?
        get() = when {
            trimmedName.isEmpty() -> NameProblem.Empty
            trimmedName == "default" -> NameProblem.Taken
            !isValidProfileSlug(trimmedName) -> NameProblem.Invalid
            else -> null
        }

    val request: ProfileRestCreateRequest
        get() = ProfileRestCreateRequest(
            name = trimmedName,
            cloneFrom = cloneFrom,
            model = model.trim().ifEmpty { null },
            provider = provider.trim().ifEmpty { null },
            soul = soul.takeIf { it.isNotBlank() },
            cloneConfig = cloneConfig,
            noAlias = noAlias,
        )

    enum class NameProblem { Empty, Taken, Invalid }
}

/** What leaving a profile with unsaved edits would drop (`profileUnsavedEditLabels`). */
enum class ProfileEdit { Description, DefaultModel, Soul }

/** Settings ▸ Profiles (`SettingsProfilesState`): the gateway's profiles and the open one's drafts. */
data class SettingsProfilesState(
    val list: LoadState<List<ProfileListEntry>>? = null,
    val searchQuery: String = "",
    val selectedName: String? = null,
    val soulOriginal: String = "",
    val soulDraft: String = "",
    val soulExists: Boolean = true,
    val soulLoading: Boolean = false,
    val soulSaving: Boolean = false,
    val descriptionDraft: String = "",
    val modelDraft: String = "",
    val providerDraft: String = "",
    val setupCommand: String? = null,
    val lastExportArchive: String? = null,
    /** Destructive confirmation (Owner Decision 2). */
    val pendingDelete: ProfileListEntry? = null,
    val saving: Boolean = false,
    val error: String? = null,
    val notice: String? = null,
) {
    val profiles: List<ProfileListEntry> get() = list?.value.orEmpty()

    val filteredProfiles: List<ProfileListEntry>
        get() {
            val q = searchQuery.trim().lowercase()
            if (q.isEmpty()) return profiles
            return profiles.filter {
                it.name.lowercase().contains(q) || it.displayName.lowercase().contains(q) ||
                    it.description.lowercase().contains(q) || it.model.orEmpty().lowercase().contains(q)
            }
        }

    val selectedProfile: ProfileListEntry?
        get() = selectedName?.let { name -> profiles.firstOrNull { it.name == name } ?: profiles.firstOrNull() }
            ?: profiles.firstOrNull { it.isDefault } ?: profiles.firstOrNull()

    val isSoulDirty: Boolean get() = soulDraft != soulOriginal

    /** The open profile's edits not saved yet. */
    val unsavedEdits: List<ProfileEdit>
        get() {
            val selected = selectedProfile
            return buildList {
                if (descriptionDraft != selected?.description.orEmpty()) add(ProfileEdit.Description)
                if (modelDraft != selected?.model.orEmpty() || providerDraft != selected?.provider.orEmpty()) add(ProfileEdit.DefaultModel)
                if (isSoulDirty) add(ProfileEdit.Soul)
            }
        }

    fun withDrafts(entry: ProfileListEntry?) = copy(
        descriptionDraft = entry?.description.orEmpty(),
        modelDraft = entry?.model.orEmpty(),
        providerDraft = entry?.provider.orEmpty(),
    )

    /** A reload of the same profile: the gateway's values go only into fields not edited. */
    fun refreshDrafts(previous: ProfileListEntry?, next: ProfileListEntry?) = copy(
        descriptionDraft = if (descriptionDraft == previous?.description.orEmpty()) next?.description.orEmpty() else descriptionDraft,
        modelDraft = if (modelDraft == previous?.model.orEmpty()) next?.model.orEmpty() else modelDraft,
        providerDraft = if (providerDraft == previous?.provider.orEmpty()) next?.provider.orEmpty() else providerDraft,
    )
}

/**
 * The gateway's agent profiles (`HermesAppModel+SettingsProfiles.swift`): it reads the Settings
 * scope's gateway, whatever its profile. A profile's description (or one Hermes writes), default
 * model and `SOUL.md`; rename, export, import, create, and delete after a confirmation. A renamed
 * or deleted profile is followed across the app.
 */
class SettingsProfilesController internal constructor(private val settings: SettingsController) {
    private val client get() = settings.client
    private val _state = MutableStateFlow(SettingsProfilesState())
    val state: StateFlow<SettingsProfilesState> = _state.asStateFlow()

    /** Another gateway drops everything; another profile of the same one only ends what was under way. */
    internal fun clearForScopeSwitch(sameGateway: Boolean) {
        if (sameGateway) {
            _state.update { it.copy(saving = false, soulSaving = false, soulLoading = false, pendingDelete = null) }
        } else {
            _state.value = SettingsProfilesState()
        }
    }

    fun setSearchQuery(query: String) = _state.update { it.copy(searchQuery = query) }

    fun updateDrafts(change: (SettingsProfilesState) -> SettingsProfilesState) = _state.update(change)

    fun revertSoul() = _state.update { it.copy(soulDraft = it.soulOriginal) }

    suspend fun load(force: Boolean = false) {
        if (!force && _state.value.list?.value != null) return
        val scope = settings.ensureScope() ?: run {
            _state.update { it.copy(list = LoadState.Failed("Select a gateway to see its profiles.")) }
            return
        }
        val generation = settings.tasks.generation
        _state.update { it.copy(list = it.list?.takeIf { l -> l.value != null } ?: LoadState.Loading, error = null) }
        try {
            val loaded = client.profilesListRest(scope.gatewayId)
            if (!settings.stillScoped(scope, generation)) return
            val before = _state.value
            val previous = before.profiles.firstOrNull { it.name == before.selectedName }
            val chosen = before.selectedName?.let { name -> loaded.firstOrNull { it.name == name } }
                ?: loaded.firstOrNull { it.isDefault } ?: loaded.firstOrNull()
            // A save or a refresh keeps what is still being edited on the same profile.
            val same = previous != null && chosen?.name == previous.name
            _state.update {
                val next = it.copy(list = LoadState.Loaded(loaded), selectedName = chosen?.name)
                if (same) next.refreshDrafts(previous, chosen) else next.withDrafts(chosen)
            }
            if (chosen != null && !(same && _state.value.isSoulDirty)) loadSoulAndCommand(scope, chosen.name, generation)
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            if (!settings.stillScoped(scope, generation)) return
            val message = e.chatMessage()
            _state.update { it.copy(error = message, list = if (it.list?.value == null) LoadState.Failed(message) else it.list) }
        }
    }

    fun launchLoad(force: Boolean = false) = settings.launch { load(force) }

    /** Open a profile: its drafts start from it, and its `SOUL.md` and setup command are read. */
    suspend fun select(name: String) {
        val scope = settings.ensureScope() ?: return
        val generation = settings.tasks.generation
        _state.update {
            it.copy(selectedName = name, lastExportArchive = null, error = null, notice = null)
                .withDrafts(it.profiles.firstOrNull { p -> p.name == name })
        }
        loadSoulAndCommand(scope, name, generation)
    }

    /** Open [name] over the list, reading its files. */
    fun launchOpen(name: String) {
        settings.openDetail(name)
        settings.launch { select(name) }
    }

    private suspend fun loadSoulAndCommand(scope: ProfileScope, name: String, generation: Int) {
        fun stillHere() = settings.stillScoped(scope, generation) && _state.value.selectedName == name
        _state.update { it.copy(soulLoading = true, soulOriginal = "", soulDraft = "", setupCommand = null) }
        try {
            val (soul, command) = coroutineScope {
                val s = async { client.profileSoulGet(scope.gatewayId, name) }
                val c = async { client.profileSetupCommand(scope.gatewayId, name) }
                s.await() to c.await()
            }
            if (stillHere()) {
                _state.update { it.copy(soulOriginal = soul.content, soulDraft = soul.content, soulExists = soul.exists, setupCommand = command) }
            }
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            if (stillHere()) _state.update { it.copy(error = e.chatMessage()) }
        }
        if (stillHere()) _state.update { it.copy(soulLoading = false) }
    }

    suspend fun create(draft: ProfileCreateDraft): Boolean {
        if (draft.nameProblem != null) return false
        return write { scope, generation ->
            val outcome = client.profileCreateRest(scope.gatewayId, draft.request)
            if (!settings.stillScoped(scope, generation)) return@write false
            _state.update { it.copy(selectedName = outcome.name, notice = outcome.warning ?: "Created profile “${outcome.name}”.") }
            load(force = true)
            true
        }
    }

    /** Create, then [then] with whether it worked (the form closes on success). */
    fun launchCreate(draft: ProfileCreateDraft, then: (Boolean) -> Unit) = settings.launch { then(create(draft)) }

    /** Rename a profile, or set the default profile's shown name (it keeps its own). */
    suspend fun rename(name: String, newName: String): Boolean = write { scope, generation ->
        val outcome = client.profileRename(scope.gatewayId, name, newName.trim())
        val follow = name != "default"
        if (!settings.stillScoped(scope, generation)) {
            if (follow) followRenamed(scope.gatewayId, outcome.oldName, outcome.newName)
            return@write false
        }
        _state.update {
            it.copy(
                selectedName = outcome.newName,
                notice = when {
                    follow -> "Renamed “${outcome.oldName}” to “${outcome.newName}”."
                    outcome.displayName.isEmpty() -> "Cleared default profile display name."
                    else -> "Updated default display name to “${outcome.displayName}”."
                },
            )
        }
        val wasOpen = follow && settings.shell.value.detail == outcome.oldName
        if (wasOpen) settings.openDetail(outcome.newName)
        load(force = true)
        if (follow) followRenamed(scope.gatewayId, outcome.oldName, outcome.newName)
        // The Settings scope may have followed the rename, which closes what was open: reopen it.
        if (wasOpen) settings.openDetail(outcome.newName)
        true
    }

    fun launchRename(name: String, newName: String) = settings.launch { rename(name, newName) }

    suspend fun saveSoul(): Boolean {
        val name = _state.value.selectedProfile?.name ?: return false
        val draft = _state.value.soulDraft
        if (_state.value.soulSaving) return false
        return settings.paneWrite(
            _state,
            start = { it.copy(soulSaving = true, error = null, notice = null) },
            end = { it.copy(soulSaving = false) },
            fail = { s, message -> s.copy(error = message) },
        ) { scope, generation ->
            client.profileSoulSet(scope.gatewayId, name, draft)
            if (!settings.stillScoped(scope, generation) || _state.value.selectedName != name) return@paneWrite false
            _state.update { it.copy(soulOriginal = draft, soulExists = true, notice = "Saved SOUL.md for “$name”.") }
            true
        }
    }

    fun launchSaveSoul() = settings.launch { saveSoul() }

    suspend fun saveDescription(): Boolean {
        val name = _state.value.selectedProfile?.name ?: return false
        val draft = _state.value.descriptionDraft
        return write { scope, generation ->
            client.profileDescriptionSet(scope.gatewayId, name, draft)
            if (!settings.stillScoped(scope, generation)) return@write false
            _state.update { it.copy(notice = "Updated description for “$name”.") }
            load(force = true)
            true
        }
    }

    fun launchSaveDescription() = settings.launch { saveDescription() }

    /** Have the gateway write a description from the profile's identity files. */
    suspend fun autoDescribe(overwrite: Boolean): Boolean {
        val name = _state.value.selectedProfile?.name ?: return false
        return write { scope, generation ->
            val out = client.profileDescribeAuto(scope.gatewayId, name, overwrite)
            if (!settings.stillScoped(scope, generation)) return@write false
            if (out.ok) {
                _state.update {
                    it.copy(
                        descriptionDraft = if (it.selectedName == name) out.description else it.descriptionDraft,
                        notice = "Generated description for “$name”.",
                    )
                }
                load(force = true)
                true
            } else {
                _state.update {
                    it.copy(
                        error = when (out.reason) {
                            "already_has_description" -> "Profile already has a description; enable overwrite to replace it."
                            "no_identity_files" -> "Profile has no SOUL.md or identity files to summarize yet."
                            else -> out.reason ?: "Could not auto-describe profile."
                        },
                    )
                }
                false
            }
        }
    }

    fun launchAutoDescribe(overwrite: Boolean) = settings.launch { autoDescribe(overwrite) }

    /** The profile's default provider and model; both empty go back to the gateway's default. */
    suspend fun saveModel(): Boolean {
        val name = _state.value.selectedProfile?.name ?: return false
        val provider = _state.value.providerDraft.trim()
        val model = _state.value.modelDraft.trim()
        return write { scope, generation ->
            client.profileModelSet(scope.gatewayId, name, provider.ifEmpty { null }, model.ifEmpty { null })
            if (!settings.stillScoped(scope, generation)) return@write false
            _state.update { it.copy(notice = "Updated model assignment for “$name”.") }
            load(force = true)
            true
        }
    }

    fun launchSaveModel() = settings.launch { saveModel() }

    /** Write an archive of the profile on the gateway's host. */
    suspend fun export(name: String, output: String?): Boolean = write { scope, generation ->
        val outcome = client.profileExport(scope.gatewayId, name, output?.trim()?.ifEmpty { null }, emptyMap())
        if (!settings.stillScoped(scope, generation)) return@write false
        _state.update { it.copy(lastExportArchive = outcome.archive, notice = "Exported “$name” to ${outcome.archive}.") }
        true
    }

    fun launchExport(name: String, output: String?) = settings.launch { export(name, output) }

    /** Restore a profile from an archive already on the gateway's host. */
    suspend fun import(archive: String, name: String?): Boolean = write { scope, generation ->
        val outcome = client.profileImport(scope.gatewayId, archive.trim(), name?.trim()?.ifEmpty { null })
        if (!settings.stillScoped(scope, generation)) return@write false
        _state.update { it.copy(selectedName = outcome.name, notice = "Imported profile “${outcome.name}”.") }
        load(force = true)
        true
    }

    fun launchImport(archive: String, name: String?, then: (Boolean) -> Unit) = settings.launch { then(import(archive, name)) }

    fun requestDelete(entry: ProfileListEntry) = _state.update {
        if (entry.isDefault) it.copy(error = "Cannot delete the default profile.") else it.copy(error = null, pendingDelete = entry)
    }

    fun cancelDelete() = _state.update { it.copy(pendingDelete = null) }

    /** The dialog clears the target as it closes, so the confirmed entry travels with the call. */
    suspend fun confirmDelete(confirmed: ProfileListEntry? = null): Boolean {
        val entry = confirmed ?: _state.value.pendingDelete ?: return false
        _state.update { it.copy(pendingDelete = null) }
        if (entry.isDefault) {
            _state.update { it.copy(error = "Cannot delete the default profile.") }
            return false
        }
        return write { scope, generation ->
            val outcome = client.deleteProfile(scope.gatewayId, entry.name)
            if (settings.stillScoped(scope, generation)) {
                if (settings.shell.value.detail == entry.name) settings.closeDetail()
                _state.update {
                    it.copy(
                        selectedName = it.selectedName.takeIf { n -> n != entry.name },
                        notice = if (outcome.settlementPending) {
                            "Deleted “${entry.name}” (identity settlement pending)."
                        } else {
                            "Deleted profile “${entry.name}”."
                        },
                    )
                }
                load(force = true)
            }
            forgetDeleted(scope.gatewayId, entry.name)
            true
        }
    }

    fun launchConfirmDelete(entry: ProfileListEntry) = settings.launch { confirmDelete(entry) }

    private suspend fun forgetDeleted(gatewayId: String, name: String) {
        settings.chat.forgetDeletedProfile(ProfileScope(gatewayId, name))
        if (settings.scope == ProfileScope(gatewayId, name)) settings.selectScope(ProfileScope(gatewayId, "default"))
    }

    private suspend fun followRenamed(gatewayId: String, from: String, to: String) {
        settings.chat.followRenamedProfile(gatewayId, from, to)
        if (settings.scope == ProfileScope(gatewayId, from)) settings.selectScope(ProfileScope(gatewayId, to))
    }

    private suspend fun write(work: suspend (ProfileScope, Int) -> Boolean): Boolean {
        if (_state.value.saving) return false
        return settings.paneWrite(
            _state,
            start = { it.copy(saving = true, error = null, notice = null) },
            end = { it.copy(saving = false) },
            fail = { s, message -> s.copy(error = message) },
            work = work,
        )
    }
}
