package tech.route.angelos.android.ui

import android.Manifest
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.WindowInsetsSides
import androidx.compose.foundation.layout.consumeWindowInsets
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.navigationBars
import androidx.compose.foundation.layout.only
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.Scaffold
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.listSaver
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.focus.focusTarget
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.input.key.onPreviewKeyEvent
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalLayoutDirection
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.res.vectorResource
import androidx.compose.ui.unit.LayoutDirection
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.navigation3.runtime.NavEntry
import androidx.navigation3.ui.NavDisplay
import tech.route.angelos.android.R
import tech.route.angelos.android.designsystem.NavigationLayout
import tech.route.angelos.android.designsystem.currentNavigationLayout
import tech.route.angelos.android.core.PromptNoticeBoard
import tech.route.angelos.android.core.RosterBot
import tech.route.angelos.android.model.AppDestination
import tech.route.angelos.android.model.AppModel
import tech.route.angelos.android.model.ChatListSource
import tech.route.angelos.android.model.ChatPromptNotices
import tech.route.angelos.android.model.ChatListTab
import tech.route.angelos.android.model.ConnectionState
import tech.route.angelos.android.model.P2pPairingInbox
import tech.route.angelos.android.model.P2pPairingInboxItem
import tech.route.angelos.android.model.PermissionStep
import tech.route.angelos.android.model.SessionRef
import tech.route.angelos.android.model.ShareInbox
import tech.route.angelos.android.model.SidebarMode
import tech.route.angelos.android.model.isSignedOutPassword
import tech.route.angelos.android.model.TopLevelDestination
import tech.route.angelos.android.model.chatListTabs
import tech.route.angelos.android.model.chatListView
import tech.route.angelos.android.model.kanbanTabShown
import tech.route.angelos.android.model.landShareInBotChat
import tech.route.angelos.android.model.landShareInNewChat
import tech.route.angelos.android.model.landShareInSession
import tech.route.angelos.android.model.setSidebarMode
import tech.route.angelos.android.model.shownChatListTab
import tech.route.angelos.android.model.transportHint
import kotlinx.coroutines.launch
import tech.route.angelos.android.platform.LOCAL_NETWORK_PERMISSION_NAME
import tech.route.angelos.android.platform.hasLocalNetworkPermission

/**
 * The app shell: the two destinations (Chats and Settings; ANDROID-PLAN §4.2) in a bottom bar, rail
 * or expanded rail by window width, each with its screen, and Capabilities and Command Center
 * under Settings' Capabilities and Status & usage rows. Back steps through a Navigation 3 back stack with the system's
 * predictive animation; the stack survives configuration changes and process death.
 */
@Composable
fun AngelosApp(
    model: AppModel,
    pairingInbox: P2pPairingInbox = remember { P2pPairingInbox() },
    shareInbox: ShareInbox = remember { ShareInbox() },
) {
    // The app language's direction, as macOS sets `layoutDirection` from `i18n.isRTL`: Arabic mirrors.
    val i18n by model.i18n.state.collectAsStateWithLifecycle()
    CompositionLocalProvider(LocalLayoutDirection provides if (i18n.isRTL) LayoutDirection.Rtl else LayoutDirection.Ltr) {
        AngelosShell(model, pairingInbox, shareInbox)
    }
}

@Composable
private fun AngelosShell(
    model: AppModel,
    pairingInbox: P2pPairingInbox,
    shareInbox: ShareInbox,
) {
    val context = LocalContext.current
    val gateways by model.gateways.collectAsStateWithLifecycle()
    val gatewaysLoaded by model.gatewaysLoaded.collectAsStateWithLifecycle()
    val needsLocalNetworkGateways by model.needsLocalNetworkPermission.collectAsStateWithLifecycle()
    var promptedLocalNetwork by rememberSaveable { mutableStateOf(false) }
    val localNetworkLauncher = rememberLauncherForActivityResult(
        ActivityResultContracts.RequestPermission(),
    ) { granted ->
        if (granted) {
            model.clearLocalNetworkPermissionNeeded()
            model.connectAll()
        }
    }
    // The in-context ask, for an install past its onboarding: never while the onboarding is on
    // screen, nor straight after it (or Settings, or a failed connect's Allow) asked this run.
    val onboardingSession by model.permissionOnboarding.session.collectAsStateWithLifecycle()
    LaunchedEffect(gateways, needsLocalNetworkGateways, onboardingSession) {
        val onboarding = model.permissionOnboarding
        if (!promptedLocalNetwork && onboardingSession == null &&
            !onboarding.wasAskedThisRun(PermissionStep.LocalNetwork) && !hasLocalNetworkPermission(context)
        ) {
            val shouldPrompt = needsLocalNetworkGateways.isNotEmpty() ||
                gateways.any { !it.paused && model.gatewayMayNeedLocalNetwork(it) }
            if (shouldPrompt) {
                promptedLocalNetwork = true
                onboarding.markRequested(PermissionStep.LocalNetwork)
                localNetworkLauncher.launch(LOCAL_NETWORK_PERMISSION_NAME)
            }
        }
    }

    var backStack by rememberSaveable(stateSaver = backStackSaver) {
        mutableStateOf(AppDestination.backStackTo(TopLevelDestination.start))
    }
    // A plugin install in flight keeps Capabilities on screen: it cannot be left mid-install (§6.7).
    fun navigate(stack: List<AppDestination>): Boolean {
        if (backStack.last() == AppDestination.Capabilities && stack.lastOrNull() != AppDestination.Capabilities &&
            !model.capabilities.mayLeave
        ) {
            return false
        }
        if (stack.isEmpty()) return false
        backStack = stack
        return true
    }
    // A tab, the palette, a shortcut or a Settings row chose a destination. Settings chosen afresh
    // opens at its main page.
    fun open(destination: AppDestination) {
        if (!navigate(AppDestination.backStackTo(destination))) return
        if (destination == AppDestination.Settings) model.settings.showMainPage()
    }
    val top = backStack.last()
    // Explicit Bots destination opens the retained All bots management screen; the screens under
    // Settings return to its main page, where their rows are.
    LaunchedEffect(top) {
        if (top == AppDestination.Bots) {
            model.chat.showRecent().join()
            model.chat.setSidebarMode(SidebarMode.Bots)
        } else {
            model.chat.setSidebarMode(SidebarMode.Sessions)
            if (top.parent == AppDestination.Settings) {
                model.settings.showMainPage()
            }
        }
    }
    val recentListState = rememberLazyListState()
    val searchListState = rememberLazyListState()
    val selectedSession by model.chat.selected.collectAsStateWithLifecycle()
    val openKanbanTask by model.kanban.task.collectAsStateWithLifecycle()
    LaunchedEffect(selectedSession?.ref, openKanbanTask?.gatewayId, openKanbanTask?.taskId) {
        val destination = backStack.last()
        if ((selectedSession != null || openKanbanTask != null) && destination != AppDestination.Chats) {
            navigate(AppDestination.backStackTo(AppDestination.Chats))
        }
    }
    // The palette and the keyboard shortcuts ask for Settings, Capabilities, Command Center, or the chat's dialogs.
    val navigationRequest by model.palette.navigationRequest.collectAsStateWithLifecycle()
    LaunchedEffect(navigationRequest) {
        navigationRequest?.let {
            open(it)
            model.palette.clearNavigationRequest()
        }
    }
    val palettePresented by model.chat.commandPalettePresented.collectAsStateWithLifecycle()
    val switcherPresented by model.chat.gatewaySwitcherPresented.collectAsStateWithLifecycle()
    var showAddGateway by rememberSaveable { mutableStateOf(false) }
    var addGatewaySessionKey by remember { mutableStateOf(0) }
    var editingGatewayId by rememberSaveable { mutableStateOf<String?>(null) }
    val editingGateway = editingGatewayId?.let { id -> gateways.firstOrNull { it.id == id } }
    // External pairing link handoff stays strictly in memory (`remember`, never `rememberSaveable`).
    var pendingPairingItem by remember { mutableStateOf<Pair<Long, P2pPairingInboxItem>?>(null) }
    fun destroyIfValid(item: P2pPairingInboxItem?) {
        if (item is P2pPairingInboxItem.Valid) {
            runCatching { item.input.secret.destroy() }
        }
    }
    DisposableEffect(Unit) {
        onDispose {
            destroyIfValid(pendingPairingItem?.second)
        }
    }
    LaunchedEffect(editingGatewayId, gateways) {
        if (editingGatewayId != null && editingGateway == null) {
            editingGatewayId = null
            if (pendingPairingItem != null && !showAddGateway) {
                model.clearP2pRedeemState()
                addGatewaySessionKey += 1
                showAddGateway = true
            }
        }
    }
    val pendingPairingToken by pairingInbox.pendingToken.collectAsStateWithLifecycle()
    LaunchedEffect(pendingPairingToken, gatewaysLoaded) {
        if (!gatewaysLoaded) return@LaunchedEffect
        val token = pendingPairingToken ?: return@LaunchedEffect
        val item = pairingInbox.consume(token) ?: return@LaunchedEffect
        val previous = pendingPairingItem?.second
        if (previous is P2pPairingInboxItem.Valid && item is P2pPairingInboxItem.Valid &&
            previous.input.preview.inviteId == item.input.preview.inviteId &&
            previous.input.preview.serverFingerprint == item.input.preview.serverFingerprint
        ) {
            if (item.input.secret !== previous.input.secret) {
                runCatching { item.input.secret.destroy() }
            }
            return@LaunchedEffect
        }
        destroyIfValid(previous)
        pendingPairingItem = token to item
        // Never stack Add Gateway on top of an already-open Edit Gateway dialog:
        // the Edit dialog displays a deferred-link notice and hands off cleanly when closed.
        if (!showAddGateway && editingGateway == null) {
            model.clearP2pRedeemState()
            showAddGateway = true
        }
    }
    val openAddGateway = {
        editingGatewayId = null
        model.clearP2pRedeemState()
        showAddGateway = true
    }
    val openEditGateway: (String) -> Unit = { id ->
        if (!showAddGateway) editingGatewayId = id
    }
    val addGatewayRequested by model.palette.addGatewayRequested.collectAsStateWithLifecycle()
    LaunchedEffect(addGatewayRequested) {
        if (addGatewayRequested) {
            openAddGateway()
            model.palette.clearAddGatewayRequest()
        }
    }
    // Root-level preview sees every key before the focused field does (§4.6 shortcuts). Key events
    // only travel the focused path, so the root holds focus itself whenever no child has it.
    val rootFocus = remember { FocusRequester() }
    LaunchedEffect(Unit) { runCatching { rootFocus.requestFocus() } }
    Box(
        Modifier
            .fillMaxSize()
            .focusRequester(rootFocus)
            .onFocusChanged { if (!it.hasFocus) runCatching { rootFocus.requestFocus() } }
            .focusTarget()
            .onPreviewKeyEvent { event ->
                val shortcut = hardwareShortcut(event) ?: return@onPreviewKeyEvent false
                model.palette.perform(shortcut)
                true
            },
    ) {
        val bots by model.chat.bots.collectAsStateWithLifecycle()
        val editor = bots.editor
        if (editor != null) {
            BotEditorPage(editor, model.chat)
            return@Box
        }
        val session = selectedSession
        // A tapped notice's chat and its prompt's row, until the chat shows it; whether the open
        // chat has something over the top toast.
        var promptReveal by remember { mutableStateOf<Pair<SessionRef, String>?>(null) }
        var chatCoversToast by remember { mutableStateOf(false) }
        LaunchedEffect(session?.ref) { if (promptReveal?.first != session?.ref) promptReveal = null }
        if (top == AppDestination.Chats && session != null) {
            val connections by model.connections.collectAsStateWithLifecycle()
            val connectionTimings by model.connectionTimings.collectAsStateWithLifecycle()
            val isOnline by model.isOnline.collectAsStateWithLifecycle()
            val gateways by model.gateways.collectAsStateWithLifecycle()
            val gwId = session.ref.gatewayId
            val gw = remember(gateways, gwId) { gateways.firstOrNull { it.id == gwId } }
            val transportHint = remember(gw) { gw?.transportHint() }
            val gwPaused = gw?.paused == true
            val gwSignedOut = gw?.isSignedOutPassword == true
            val localNetworkMissing = rememberLocalNetworkMissing(model, listOfNotNull(gw), connections)
            val requestPermission = rememberPermissionRequester(model)
            key(session.ref) {
                // Not dialled yet (the first moments of a launch) is on its way, not offline.
                ChatScreen(
                    session,
                    model.chat,
                    connections[gwId] ?: if (gwPaused || gwSignedOut) ConnectionState.Disconnected else ConnectionState.Connecting,
                    onReconnect = { model.connect(gwId, interactive = true) },
                    onResume = { model.launchSetGatewayPaused(gwId, false) },
                    paused = gwPaused,
                    isOnline = isOnline,
                    connectionTiming = connectionTimings[gwId],
                    nowMs = { model.currentTimeMs },
                    transportHint = transportHint,
                    localNetworkMissing = gwId in localNetworkMissing,
                    onAllowLocalNetwork = { requestPermission(PermissionStep.LocalNetwork) },
                    signedOutPassword = gwSignedOut,
                    onSignIn = { openEditGateway(gwId) },
                    gatewayName = gw?.name,
                    revealRow = promptReveal?.takeIf { it.first == session.ref }?.second,
                    onRevealed = { promptReveal = null },
                    onCoversToast = { chatCoversToast = it },
                )
            }
        } else {
            val back = { navigate(backStack.dropLast(1)) }
            val shellScope = rememberCoroutineScope()
            var searchOpen by rememberSaveable { mutableStateOf(false) }
            val activeGateway by model.activeGateway.collectAsStateWithLifecycle()
            val connections by model.connections.collectAsStateWithLifecycle()
            val gateway = activeGateway ?: gateways.firstOrNull()
            val connection = gateway?.let { connections[it.id] } ?: ConnectionState.Disconnected
            val layout by model.chat.listLayout.collectAsStateWithLifecycle()
            val recent by model.chat.recent.collectAsStateWithLifecycle()
            val attention by model.chat.attention.collectAsStateWithLifecycle()
            val searchQuery by model.chat.searchQuery.collectAsStateWithLifecycle()
            val picking by model.chat.chatSelection.collectAsStateWithLifecycle()
            val gatewaySelectionPending by model.gatewaySelectionPending.collectAsStateWithLifecycle()
            val kanbanStates by model.kanban.gateways.collectAsStateWithLifecycle()
            val kanbanNeeds by model.kanban.needs.collectAsStateWithLifecycle()
            val kanbanTask by model.kanban.task.collectAsStateWithLifecycle()
            val kanbanNewTask by model.kanban.newTask.collectAsStateWithLifecycle()
            val kanbanShown = kanbanTabShown(gateway, kanbanStates, connection, kanbanNeeds.isNotEmpty())
            val tab = shownChatListTab(layout.tabFor(gateway?.id), kanbanShown)
            val tabs = chatListTabs(kanbanShown)
            val listedGateways = remember(gateways, activeGateway, layout.showAllGateways) { model.chat.listedGateways }
            val barView = remember(listedGateways, recent, connections, attention, tab) {
                chatListView(
                    listedGateways.map { gw ->
                        ChatListSource(gw.id, recent[gw.id], connections[gw.id] == ConnectionState.Connected, null)
                    },
                    attention,
                    tab,
                )
            }
            val kanbanDetailOpen = top == AppDestination.Chats && tab == ChatListTab.Kanban &&
                ((kanbanNewTask != null && kanbanNewTask?.gatewayId == gateway?.id) ||
                    (kanbanTask != null && kanbanTask?.gatewayId == gateway?.id))
            val showBar = !kanbanDetailOpen
            val selectTab: (ChatListTab) -> Unit = { selection ->
                if (top != AppDestination.Chats) {
                    if (navigate(AppDestination.backStackTo(AppDestination.Chats))) {
                        searchOpen = false
                        model.chat.search("")
                        model.chat.showRecent()
                        shellScope.launch {
                            recentListState.requestScrollToItem(0)
                            model.selectChatListTab(selection)
                        }
                    }
                } else if (selection != tab) {
                    searchOpen = false
                    model.chat.search("")
                    shellScope.launch {
                        recentListState.requestScrollToItem(0)
                        model.selectChatListTab(selection)
                    }
                }
            }
            val showSearch = tab != ChatListTab.Kanban && (searchOpen || searchQuery.isNotBlank())
            val barSwipe = Modifier.tabSwipe(
                enabled = top == AppDestination.Chats && picking == null && !showSearch && !gatewaySelectionPending,
            ) { step ->
                tabs.getOrNull(tabs.indexOf(tab) + step)?.let(selectTab)
            }
            Scaffold(
                contentWindowInsets = WindowInsets(0, 0, 0, 0),
                bottomBar = {
                    if (showBar) {
                        Box(barSwipe) {
                            ChatListNavigationBar(
                                selected = when (top.tab) {
                                    TopLevelDestination.Chats -> tab
                                    TopLevelDestination.Settings -> null
                                },
                                chatsAttentionCount = barView.chatsAttentionCount,
                                messagingAttention = barView.messagingAttention,
                                kanbanNeedsYouCount = kanbanNeeds.size,
                                tabs = tabs,
                                onSettings = { open(AppDestination.Settings) },
                                onSelect = selectTab,
                            )
                        }
                    }
                },
            ) { shellPadding ->
                Box(
                    Modifier
                        .fillMaxSize()
                        .padding(bottom = shellPadding.calculateBottomPadding())
                        .then(
                            if (showBar) Modifier.consumeWindowInsets(WindowInsets.navigationBars.only(WindowInsetsSides.Bottom))
                            else Modifier
                        )
                ) {
                    NavDisplay(
                        backStack = backStack,
                        onBack = { back() },
                        entryProvider = { destination ->
                            NavEntry(destination) {
                                when (destination) {
                                    AppDestination.Chats -> RecentSessionsScreen(
                                        model, recentListState, searchListState,
                                        onAddGateway = openAddGateway,
                                        onOpenAllBots = { open(AppDestination.Bots) },
                                        onSettings = { open(AppDestination.Settings) },
                                        onEditGateway = openEditGateway,
                                        searchOpen = searchOpen,
                                        onSearchOpenChange = { searchOpen = it },
                                    )
                                    AppDestination.Bots -> AllBotsScreen(model, onBack = { back() })
                                    AppDestination.Settings -> SettingsScreen(
                                        model,
                                        onAddGateway = openAddGateway,
                                        onOpen = { open(it) },
                                        onEditGateway = { gw -> openEditGateway(gw.id) },
                                    )
                                    AppDestination.Capabilities -> CapabilitiesScreen(model, onBack = { back() })
                                    AppDestination.CommandCenter -> CommandCenterScreen(model, onBack = { back() })
                                }
                            }
                        },
                    )
                }
            }
        }
        val sessionImport by model.commandCenter.sessionImport.collectAsStateWithLifecycle()
        // Prompts waiting in the chats not on screen, over the list and the open chat
        // alike; the open chat's own prompts are answered in its cards.
        val openPrompts by model.chat.openPrompts.collectAsStateWithLifecycle()
        val noticeBoard = remember { PromptNoticeBoard() }
        val noticeToast = remember { PromptToastState() }
        val shownChat = session?.ref?.takeIf { top == AppDestination.Chats }
        val notices = remember(openPrompts, shownChat) {
            ChatPromptNotices.notices(noticeBoard, openPrompts, setOfNotNull(shownChat))
        }
        PromptNoticeToast(
            state = noticeToast,
            notices = notices,
            onOpen = { notice ->
                promptReveal = notice.ref to notice.rowId
                model.chat.openSessionFromNotification(notice.ref)
            },
            modifier = Modifier.align(Alignment.TopCenter),
            covered = chatCoversToast || palettePresented || switcherPresented || sessionImport.shown ||
                showAddGateway || editingGateway != null || model.chat.dialogCoversToast(),
            preferMinimised = shownChat != null && currentNavigationLayout() == NavigationLayout.BottomBar,
        )
        if (palettePresented) CommandPaletteOverlay(model)
        if (switcherPresented) GatewaySwitcherOverlay(model)
        if (sessionImport.shown) SessionImportOverlay(model)
        editingGateway?.let { gw ->
            val defaultOperator by model.defaultOperatorName.collectAsStateWithLifecycle()
            GatewayEditorDialog(
                model = model,
                existing = gw,
                defaultOperatorName = defaultOperator,
                isCompact = currentNavigationLayout() == NavigationLayout.BottomBar,
                incomingPairingItem = pendingPairingItem,
                onDiscardIncomingPairingItem = { discardedToken ->
                    val current = pendingPairingItem
                    if (current?.first == discardedToken) {
                        destroyIfValid(current.second)
                        pendingPairingItem = null
                    }
                },
                onOpenIncomingPairingLink = {
                    editingGatewayId = null
                    if (pendingPairingItem != null) {
                        model.clearP2pRedeemState()
                        addGatewaySessionKey += 1
                        showAddGateway = true
                    }
                },
                onDismiss = {
                    editingGatewayId = null
                    if (pendingPairingItem != null) {
                        model.clearP2pRedeemState()
                        addGatewaySessionKey += 1
                        showAddGateway = true
                    }
                },
            )
        }
        if (showAddGateway && editingGateway == null) {
            val defaultOperator by model.defaultOperatorName.collectAsStateWithLifecycle()
            key(addGatewaySessionKey) {
                GatewayEditorDialog(
                    model = model,
                    existing = null,
                    defaultOperatorName = defaultOperator,
                    defaultMakeActive = gateways.isEmpty(),
                    hasOtherGateways = gateways.isNotEmpty(),
                    isCompact = currentNavigationLayout() == NavigationLayout.BottomBar,
                    incomingPairingItem = pendingPairingItem,
                    onConsumeIncomingPairingItem = { consumedToken ->
                        if (pendingPairingItem?.first == consumedToken) {
                            pendingPairingItem = null
                        }
                    },
                    onDiscardIncomingPairingItem = { discardedToken ->
                        val current = pendingPairingItem
                        if (current?.first == discardedToken) {
                            destroyIfValid(current.second)
                            pendingPairingItem = null
                        }
                    },
                    onDismiss = {
                        if (pendingPairingItem != null) {
                            // Keep an unconsumed link (arrived during Direct/SSH save, in-progress
                            // pairing, or the Pending card) and open a fresh P2P confirmation.
                            model.clearP2pRedeemState()
                            addGatewaySessionKey += 1
                            showAddGateway = true
                        } else {
                            showAddGateway = false
                        }
                    },
                )
            }
        }
        // Mounted at shell level so SSH host-key and passphrase prompts appear whether the gateway
        // was added or reconnected from Chats, empty states, Command Palette, or Settings.
        SshPromptDialogs(model = model, gateways = gateways)

        // Share to Angelos (variant A) modal bottom sheet over Home.
        val pendingShare by shareInbox.pending.collectAsStateWithLifecycle()
        LaunchedEffect(pendingShare?.id) {
            if (pendingShare != null) {
                shareInbox.evictIfExpired()
            }
        }
        val recentByGateway by model.chat.recent.collectAsStateWithLifecycle()
        if (gatewaysLoaded) {
            pendingShare?.takeUnless { it.openingBot }?.let { share ->
                val activeGateway = gateways.firstOrNull { it.isActive } ?: gateways.firstOrNull()
                val activeSessions = activeGateway?.let { recentByGateway[it.id]?.rows }.orEmpty()
                val projectTrees by model.chat.projectTrees.collectAsStateWithLifecycle()
                val activeProjects = remember(activeGateway, projectTrees) {
                    val gwId = activeGateway?.id ?: return@remember emptyList()
                    val seen = LinkedHashMap<String, tech.route.angelos.android.core.ProjectNode>()
                    for ((scope, load) in projectTrees) {
                        if (scope.gatewayId != gwId) continue
                        val tree = load.value ?: continue
                        for (node in tree.projects) {
                            if (node.isNoProject) continue
                            seen.putIfAbsent(node.id, node)
                        }
                    }
                    seen.values.toList()
                }
                val activeBots = remember(activeGateway, bots.rosters) {
                    activeGateway?.let { gw ->
                        bots.rosters[gw.id]?.value.orEmpty().map { profile ->
                            RosterBot(gatewayId = gw.id, gatewayName = gw.name, profile = profile)
                        }
                    }.orEmpty()
                }
                SharePickerSheet(
                    gatewayName = activeGateway?.name,
                    payload = share.openError?.let { share.payload.copy(errorBanner = it) } ?: share.payload,
                    sessions = activeSessions,
                    bots = activeBots,
                    projects = activeProjects,
                    onSelectChat = { dest ->
                        val gw = activeGateway ?: return@SharePickerSheet
                        val consumed = shareInbox.consume(share.id) ?: return@SharePickerSheet
                        navigate(AppDestination.backStackTo(AppDestination.Chats))
                        model.chat.landShareInSession(
                            gatewayId = gw.id,
                            sessionId = dest.sessionId,
                            profile = dest.profile,
                            title = dest.title,
                            share = consumed,
                            projectLabel = dest.projectName,
                        )
                    },
                    onSelectBot = { botDest ->
                        val bot = activeBots.firstOrNull { it.profile.name.equals(botDest.profile, ignoreCase = true) }
                            ?: return@SharePickerSheet
                        navigate(AppDestination.backStackTo(AppDestination.Chats))
                        model.chat.landShareInBotChat(bot = bot, share = share, inbox = shareInbox)
                    },
                    onSelectNewChat = { profile ->
                        val gw = activeGateway ?: return@SharePickerSheet
                        val consumed = shareInbox.consume(share.id) ?: return@SharePickerSheet
                        navigate(AppDestination.backStackTo(AppDestination.Chats))
                        model.chat.landShareInNewChat(gatewayId = gw.id, profile = profile, share = consumed)
                    },
                    onSelectNewChatInProject = { profile, proj ->
                        val gw = activeGateway ?: return@SharePickerSheet
                        val consumed = shareInbox.consume(share.id) ?: return@SharePickerSheet
                        navigate(AppDestination.backStackTo(AppDestination.Chats))
                        model.chat.landShareInNewChat(
                            gatewayId = gw.id,
                            profile = profile,
                            share = consumed,
                            projectId = proj.projectId,
                            projectLabel = proj.name,
                            cwd = proj.path,
                        )
                    },
                    onOpenToPair = {
                        shareInbox.discard(share.id)
                        openAddGateway()
                    },
                    onDismiss = {
                        shareInbox.discard(share.id)
                    },
                )
            }
        }
    }
}

/** A screen under Settings (Capabilities, Command Center, a Settings sub-page): its top bar's way back. */
@Composable
internal fun BackToSettingsButton(onBack: () -> Unit) {
    IconButton(onClick = onBack, modifier = Modifier.testTag(BACK_TO_SETTINGS_TAG)) {
        Icon(Icons.AutoMirrored.Filled.ArrowBack, contentDescription = stringResource(R.string.navigation_back_to_settings))
    }
}

/** Test tag on [BackToSettingsButton]. */
const val BACK_TO_SETTINGS_TAG = "back-to-settings"

/**
 * The back stack by destination name. A stack an older build saved (Capabilities or Command
 * Center as tabs, a name this build dropped) restores in today's shape ([AppDestination.restoreBackStack]).
 */
internal val backStackSaver = listSaver<List<AppDestination>, String>(
    save = { stack -> stack.map { it.name } },
    restore = { names -> AppDestination.restoreBackStack(names) },
)

@Composable
internal fun TopLevelChatsIcon(): ImageVector = ImageVector.vectorResource(R.drawable.ic_destination_chats)
