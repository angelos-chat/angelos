package tech.route.angelos.android.model

import tech.route.angelos.android.core.BotAppearance
import tech.route.angelos.android.core.BotAvatarPick
import tech.route.angelos.android.core.BotCapabilityKind
import tech.route.angelos.android.core.BotCapabilityPicks
import tech.route.angelos.android.core.BotGatewayOption
import tech.route.angelos.android.core.BotGatewayRosterInput
import tech.route.angelos.android.core.BotMentionItem
import tech.route.angelos.android.core.BotMeta
import tech.route.angelos.android.core.BotMetaPatch
import tech.route.angelos.android.core.BotMetaSaveOutcome
import tech.route.angelos.android.core.BotMiddlewareOutput
import tech.route.angelos.android.core.BotRgb
import tech.route.angelos.android.core.BotRosterSection
import tech.route.angelos.android.core.BotSession
import tech.route.angelos.android.core.CapabilityPick
import tech.route.angelos.android.core.GatewayConfig
import tech.route.angelos.android.core.HermesClientInterface
import tech.route.angelos.android.core.HermesException
import tech.route.angelos.android.core.McpCatalogEntry
import tech.route.angelos.android.core.McpServerDraft
import tech.route.angelos.android.core.ModelOptions
import tech.route.angelos.android.core.ProfileConfigureRequest
import tech.route.angelos.android.core.ProfileCreateRequest
import tech.route.angelos.android.core.ProfileDetails
import tech.route.angelos.android.core.ProfileSummary
import tech.route.angelos.android.core.RosterBot
import tech.route.angelos.android.core.RoutineAction
import tech.route.angelos.android.core.RoutineJob
import tech.route.angelos.android.core.SkillHubHit
import tech.route.angelos.android.core.botAppearance
import tech.route.angelos.android.core.botAvatarBytes
import tech.route.angelos.android.core.botAvatarEdge
import tech.route.angelos.android.core.botAvatarMaxBytes
import tech.route.angelos.android.core.botAvatarPick
import tech.route.angelos.android.core.botCapabilityPicksApplying
import tech.route.angelos.android.core.botCapabilityPicksFromDetails
import tech.route.angelos.android.core.botCapabilityPicksIsDirty
import tech.route.angelos.android.core.botCapabilityPicksSet
import tech.route.angelos.android.core.botCapabilityPicksVisibleToolsets
import tech.route.angelos.android.core.botChatEmptyText
import tech.route.angelos.android.core.botColorSwatches
import tech.route.angelos.android.core.botComposeSoul
import tech.route.angelos.android.core.botCreateFirstHint
import tech.route.angelos.android.core.botDefaultShape
import tech.route.angelos.android.core.botDisplayName
import tech.route.angelos.android.core.botEnsureMessagingProtocol
import tech.route.angelos.android.core.botHandle
import tech.route.angelos.android.core.botHandleForBot
import tech.route.angelos.android.core.botHasMentionToken
import tech.route.angelos.android.core.botHiddenToolsets
import tech.route.angelos.android.core.botHslToRgb
import tech.route.angelos.android.core.botIsActive
import tech.route.angelos.android.core.botIsBackfilledFacePng
import tech.route.angelos.android.core.botKickoffText
import tech.route.angelos.android.core.botMentionCompletions
import tech.route.angelos.android.core.botMentionNameForms
import tech.route.angelos.android.core.botMentionNote
import tech.route.angelos.android.core.botMentionTag
import tech.route.angelos.android.core.botMessagingProtocolSection
import tech.route.angelos.android.core.botMiddleware
import tech.route.angelos.android.core.botNeverResetsNotice
import tech.route.angelos.android.core.botParseColor
import tech.route.angelos.android.core.botPrimaryColorHex
import tech.route.angelos.android.core.botProfileHue
import tech.route.angelos.android.core.botProfileSlug
import tech.route.angelos.android.core.botResolveMentions
import tech.route.angelos.android.core.botRgbFromHex
import tech.route.angelos.android.core.botRosterFilter
import tech.route.angelos.android.core.botRosterOrdered
import tech.route.angelos.android.core.botRosterPreferReachable
import tech.route.angelos.android.core.botRosterSections
import tech.route.angelos.android.core.botRosterUnion
import tech.route.angelos.android.core.botRoutineActive
import tech.route.angelos.android.core.botRoutineIssue
import tech.route.angelos.android.core.botSubtitle
import tech.route.angelos.android.core.botTitleCase
import tech.route.angelos.android.core.botTitledProfile
import tech.route.angelos.android.core.duplicateProfileName
import tech.route.angelos.android.core.routineIsLegacyDelegated
import tech.route.angelos.android.core.routineJobsForBot
import tech.route.angelos.android.core.routineTitle
import kotlin.coroutines.cancellation.CancellationException
import kotlin.coroutines.coroutineContext
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.Deferred
import kotlinx.coroutines.Job
import kotlinx.coroutines.async
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch

// MARK: - RosterBot & BotCapabilityPicks extensions (`BotRoster.swift`, `BotCapabilities.swift`)

val RosterBot.id: String
    get() = "$gatewayId::${profile.name}"

val RosterBot.scope: ProfileScope
    get() = ProfileScope(gatewayId, profile.name)

val RosterBot.name: String
    get() = profile.name

val RosterBot.meta: BotMeta?
    get() = profile.botMeta

val RosterBot.isHidden: Boolean
    get() = meta?.hidden == true

val RosterBot.isPinned: Boolean
    get() = meta?.pinned == true

val RosterBot.isDefault: Boolean
    get() = profile.name.trim().equals("default", ignoreCase = true)

val RosterBot.canonicalIds: List<String>
    get() = listOfNotNull(profile.canonicalSession?.id, profile.canonicalSession?.resolvedId).filter { it.isNotEmpty() }

val RosterBot.activitySession: BotSession?
    get() = profile.canonicalSession

val RosterBot.activityMs: Double
    get() = maxOf(meta?.created ?: 0.0, (activitySession?.lastActive ?: 0.0) * 1000.0)

val BotCapabilityPicks.visibleToolsets: List<CapabilityPick>
    get() = botCapabilityPicksVisibleToolsets(this)

val BotCapabilityPicks.isDirty: Boolean
    get() = botCapabilityPicksIsDirty(this)

fun BotCapabilityPicks.withSet(kind: BotCapabilityKind, name: String, enabled: Boolean): BotCapabilityPicks =
    botCapabilityPicksSet(this, kind, name, enabled)

fun BotCapabilityPicks.applying(to: ProfileConfigureRequest = ProfileConfigureRequest()): ProfileConfigureRequest =
    botCapabilityPicksApplying(this, to)

fun botCapabilityPicksFrom(details: ProfileDetails): BotCapabilityPicks =
    botCapabilityPicksFromDetails(details)

/**
 * Hermes Bots' client-side rules (`BotRoster.swift:69-509`, `HermesAppModel+Bots.swift:746-761`),
 * delegating directly to the shared Rust core.
 */
object BotRules {
    val primaryColorHex: String get() = botPrimaryColorHex()
    val kickoffText: String get() = botKickoffText()
    val chatEmptyText: String get() = botChatEmptyText()
    val createFirstHint: String get() = botCreateFirstHint()
    val neverResetsNotice: String get() = botNeverResetsNotice()
    val hiddenToolsets: Set<String> get() = botHiddenToolsets().toSet()
    val swatches: List<String> get() = botColorSwatches()

    fun union(rosters: List<BotGatewayRosterInput>): List<RosterBot> = botRosterUnion(rosters)
    fun preferReachable(bots: List<RosterBot>): List<RosterBot> = botRosterPreferReachable(bots)
    fun ordered(bots: List<RosterBot>): List<RosterBot> = botRosterOrdered(bots)
    fun sections(bots: List<RosterBot>, gateways: List<BotGatewayOption>): List<BotRosterSection> =
        botRosterSections(bots, gateways)
    fun filter(bots: List<RosterBot>, query: String, focusedGatewayId: String?): List<RosterBot> =
        botRosterFilter(bots, query, focusedGatewayId)
    fun handle(name: String, hermesHandleTaken: Boolean): String = botHandle(name, hermesHandleTaken)
    fun handle(bot: RosterBot): String = botHandleForBot(bot)
    fun subtitle(bot: RosterBot): String = botSubtitle(bot)
    fun displayName(bot: RosterBot, remote: Boolean): String = botDisplayName(bot, remote)
    fun titleCase(text: String): String = botTitleCase(text)
    fun mentionNameForms(value: String?): List<String> = botMentionNameForms(value)
    fun mentionTag(bot: RosterBot): String = botMentionTag(bot)
    fun isActive(bot: RosterBot, live: ProfileScope?): Boolean =
        botIsActive(bot, live?.gatewayId, live?.profile)
    fun mentionCompletions(query: String, roster: List<RosterBot>, live: ProfileScope?): List<BotMentionItem> =
        botMentionCompletions(query, roster, live?.gatewayId, live?.profile)
    fun resolveMentions(text: String, roster: List<RosterBot>, live: ProfileScope?): List<RosterBot> =
        botResolveMentions(text, roster, live?.gatewayId, live?.profile)
    fun mentionNote(bots: List<RosterBot>): String = botMentionNote(bots)
    fun middleware(text: String, roster: List<RosterBot>, live: ProfileScope?, onCanonicalChat: Boolean): BotMiddlewareOutput? =
        botMiddleware(text, roster, live?.gatewayId, live?.profile, onCanonicalChat)
    fun hasMentionToken(text: String): Boolean = botHasMentionToken(text)
    fun defaultShape(name: String): String = botDefaultShape(name)
    fun profileHue(name: String): Int? = botProfileHue(name)
    fun appearance(bot: RosterBot): BotAppearance = botAppearance(bot)
    fun parseColor(text: String): BotRgb? = botParseColor(text)
    fun rgb(hex: String): BotRgb? = botRgbFromHex(hex)
    fun hsl(h: Double, s: Double, l: Double): BotRgb = botHslToRgb(h, s, l)
    fun isBackfilledFacePng(dataUrl: String): Boolean = botIsBackfilledFacePng(dataUrl)
    fun messagingProtocolSection(name: String, roster: List<RosterBot>): String =
        botMessagingProtocolSection(name, roster)
    fun ensureMessagingProtocol(soul: String, name: String, roster: List<RosterBot>, serverInjects: Boolean): String =
        botEnsureMessagingProtocol(soul, name, roster, serverInjects)
    fun composeSoul(
        name: String,
        title: String,
        description: String,
        customSoul: String,
        roster: List<RosterBot>,
        serverInjects: Boolean,
    ): String = botComposeSoul(name, title, description, customSoul, roster, serverInjects)
    fun titled(name: String, title: String): ProfileSummary = botTitledProfile(name, title)
    fun routineIssue(job: RoutineJob): String? = botRoutineIssue(job)
    fun routineActive(job: RoutineJob): Boolean = botRoutineActive(job)
}

/**
 * Picked avatar images, as desktop normalises them (`HermesAppModel+Bots.swift:765-783`).
 */
object BotAvatarImage {
    val edge: Int get() = botAvatarEdge().toInt()
    val maxBytes: Int get() = botAvatarMaxBytes().toInt()

    fun pick(png: ByteArray?): BotAvatarPick = botAvatarPick(png)
    fun bytes(dataUrl: String): ByteArray? = botAvatarBytes(dataUrl)
}

/** What the composer's completion popover shows for the word being typed (`ComposerModels.swift:63-93`). */
sealed interface CompletionTrigger {
    data class Slash(val typed: String) : CompletionTrigger
    data class Path(val word: String) : CompletionTrigger

    fun apply(item: String, to: String): String = apply(item, to, this)

    companion object {
        fun detect(text: String): CompletionTrigger? {
            if (text.startsWith("/") && !text.contains('\n') && !text.drop(1).contains(' ')) {
                return Slash(text)
            }
            val last = text.split(' ').lastOrNull() ?: return null
            if (!last.startsWith("@") || last.contains('\n')) return null
            return Path(last.drop(1))
        }

        fun apply(item: String, to: String, trigger: CompletionTrigger): String = when (trigger) {
            is Slash -> {
                val command = if (item.startsWith("/")) item else "/$item"
                if (command.endsWith(" ")) command else "$command "
            }
            is Path -> to.dropLast(trigger.word.length + 1) + "@" + item
        }
    }
}

/** A gateway that failed to give its roster (`HermesAppModel+Bots.swift:69-73`). */
data class BotRosterFailure(
    val gatewayId: String,
    val message: String,
) {
    val id: String get() = gatewayId
}

/** The create / edit dialog (`HermesAppModel+Bots.swift:76-86`). */
sealed interface BotEditorRequest {
    val id: String

    data class Create(val gatewayId: String) : BotEditorRequest {
        override val id: String get() = "create:$gatewayId"
    }

    data class Edit(val bot: RosterBot) : BotEditorRequest {
        override val id: String get() = "edit:${bot.id}"
    }
}

/** What the create / edit dialog fills in (`HermesAppModel+Bots.swift:89-106`). */
data class BotForm(
    val gatewayId: String,
    val name: String = "",
    val description: String = "",
    val soul: String = "",
    val model: String = "",
    val provider: String = "",
    val color: String? = null,
    val shape: String? = null,
    val capabilities: BotCapabilityPicks? = null,
)

/** How a dialog's save went (`HermesAppModel+Bots.swift:109-114`). */
sealed interface BotSaveResult {
    data object Done : BotSaveResult
    data class ConfirmModel(val message: String) : BotSaveResult
    data class Failed(val message: String) : BotSaveResult
}

/** The edit dialog's Skills Hub and MCP setup state (`BotCapabilities.swift:66-76`). */
data class BotToolsState(
    val hubQuery: String = "",
    val hubResults: List<SkillHubHit>? = null,
    val hubSearching: Boolean = false,
    val installing: String? = null,
    val installed: Set<String> = emptySet(),
    val catalog: List<McpCatalogEntry> = emptyList(),
    val mcpStatus: Map<String, String> = emptyMap(),
    val mcpBusy: String? = null,
)

/** Hermes Bots' state in the model (`HermesAppModel+Bots.swift:5-31`). */
data class BotsState(
    val rosters: Map<String, LoadState<List<ProfileSummary>>> = emptyMap(),
    val protocolInjected: Map<String, Boolean> = emptyMap(),
    val avatars: Map<String, String> = emptyMap(),
    val unread: Set<String> = emptySet(),
    val opening: Set<String> = emptySet(),
    val busy: Set<String> = emptySet(),
    val routines: Map<String, LoadState<List<RoutineJob>>> = emptyMap(),
    val routineTotals: Map<String, Int> = emptyMap(),
    val routinesBusy: Set<String> = emptySet(),
    val editor: BotEditorRequest? = null,
    val showHidden: Boolean = false,
    val query: String = "",
    val chats: Map<SessionRef, String> = emptyMap(),
    val installIds: Map<String, String> = emptyMap(),
)

/** Visible and hidden roster sections (`HermesAppModel.botSections`). */
data class BotSections(
    val visible: List<BotRosterSection>,
    val hidden: List<RosterBot>,
)

/** A share can use the attached session before a normal open finishes its intro or resync. */
internal class BotChatFlight(val forShare: Boolean, val previous: ChatSession?) {
    var hasShare = forShare
    /** The bot's known chat shown at the tap, from the device's copy (§3o.B), and whether the tap made it. */
    var preview: ChatSession? = null
    var previewCreated = false
    val ready = CompletableDeferred<ChatSession?>()
    lateinit var task: Deferred<ChatSession?>
}

/** Bookkeeping the views never read (`HermesAppModel+Bots.swift:34-59`). */
class BotTasks {
    internal val rosterRefresh = mutableMapOf<String, Job>()
    internal val changeRefresh = mutableMapOf<String, Job>()
    internal val chatOpens = mutableMapOf<String, BotChatFlight>()
    val watermarks = mutableMapOf<String, Double>()
    val seeded = mutableSetOf<String>()
    val avatarsAsked = mutableSetOf<String>()
    var panesShown: Int = 0
    internal var poller: Job? = null
    var appActive: Boolean = true
    var lastColdReadMs: Long? = null
    val lastRosterReadMs = mutableMapOf<String, Long>()
    var changeReadIntervalMs: Long = 5_000L
    val introWanted = mutableSetOf<String>()
    var openGeneration: Int = 0
}
