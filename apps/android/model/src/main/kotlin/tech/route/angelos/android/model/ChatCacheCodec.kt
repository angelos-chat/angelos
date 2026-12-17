package tech.route.angelos.android.model

import tech.route.angelos.android.core.decodeTurnFailure
import tech.route.angelos.android.core.encodeTurnFailure

import tech.route.angelos.android.core.ClarifyQuestion
import tech.route.angelos.android.core.GatewayConfig
import tech.route.angelos.android.core.MessageFile
import tech.route.angelos.android.core.MessageFileKind
import tech.route.angelos.android.core.ProfileSessions
import tech.route.angelos.android.core.ProfileSummary
import tech.route.angelos.android.core.SessionSummary
import tech.route.angelos.android.core.TodoItem

/**
 * Whose a cached slot is: the gateway's id and the address it dials. A gateway edited to point at
 * another server reads its old slots as misses, so one server's chats never show under another.
 */
fun chatCacheScope(gateway: GatewayConfig): String = listOf(
    gateway.id, gateway.mode, gateway.endpoint, gateway.sshHost.orEmpty(), gateway.sshUser.orEmpty(),
    gateway.sshPort?.toString().orEmpty(), gateway.sshRemotePort?.toString().orEmpty(),
).joinToString("\u001F")

/** A chat's timeline as the cache last saw it settled. */
data class CachedTranscript(val title: String?, val entries: List<TimelineEntry>, val savedAtMs: Long)

/**
 * The chat cache's plaintext format, JSON through [SettingsJson]. Every payload names its
 * [VERSION], its kind and its owner; a mismatch, or anything that does not parse, decodes as a miss
 * (`null`), never as an error. The platform store seals these bytes before anything reaches disk.
 *
 * Kept: what the chat list and the timeline draw. Never kept: approvals and questions still waiting
 * (an answer must go to a live prompt), tool calls still running, the private copies sent images
 * were read from, streaming text, and per-profile errors.
 */
object ChatCacheCodec {
    const val VERSION = 1L

    private object Miss : RuntimeException()

    // MARK: - The chat list

    fun encodeList(scope: String, groups: List<ProfileSessions>, savedAtMs: Long): ByteArray =
        encode(
            mapOf(
                "v" to VERSION, "kind" to "list", "scope" to scope, "saved" to savedAtMs,
                "groups" to groups.map(::groupJson),
            ),
        )

    fun decodeList(scope: String, bytes: ByteArray): List<ProfileSessions>? = decoding(bytes) { root ->
        root.expect("list", scope)
        root.list("groups").map { parseGroup(it.obj()) }
    }

    // MARK: - One chat's timeline

    /**
     * The chat's cacheable entries, oldest dropped first until the payload fits [maxBytes]; `null`
     * when there is nothing to keep or not even the newest entry fits.
     */
    fun encodeTranscript(
        scope: String,
        profile: String,
        sessionId: String,
        title: String?,
        entries: List<TimelineEntry>,
        savedAtMs: Long,
        maxBytes: Int,
    ): ByteArray? {
        val header = SettingsJson.write(
            buildMap {
                put("v", VERSION)
                put("kind", "chat")
                put("scope", scope)
                put("profile", profile)
                put("session", sessionId)
                put("saved", savedAtMs)
                title?.let { put("title", it) }
            },
        )
        val parts = entries.filter { it.isCacheable }.map { SettingsJson.write(entryJson(it)) }
        val budget = maxBytes - utf8Length(header) - ENTRIES_FRAME.length
        var start = parts.size
        var used = 0
        while (start > 0) {
            val next = utf8Length(parts[start - 1]) + 1
            if (used + next > budget) break
            used += next
            start--
        }
        if (start == parts.size) return null
        val json = StringBuilder(header.length + used + ENTRIES_FRAME.length)
            .append(header, 0, header.length - 1)
            .append(",\"entries\":[")
        parts.subList(start, parts.size).joinTo(json, ",")
        json.append("]}")
        return json.toString().toByteArray(Charsets.UTF_8)
    }

    fun decodeTranscript(
        scope: String,
        profile: String,
        ref: SessionRef,
        bytes: ByteArray,
    ): CachedTranscript? = decoding(bytes) { root ->
        root.expect("chat", scope)
        if (root["profile"] != profile || root["session"] != ref.sessionId) throw Miss
        val entries = root.list("entries").map { parseEntry(it.obj(), ref) }
        // A repeated id would break the timeline's keys.
        if (entries.mapTo(HashSet()) { it.id }.size != entries.size) throw Miss
        CachedTranscript(root.str("title"), entries, root.long("saved") ?: 0)
    }

    // MARK: - The chat list's layout

    /**
     * The layout's own version: it changes apart from the lists'. Each gateway's part names the
     * scope it was saved under ([chatCacheScope], from [scopeOf]); a gateway with none is left out.
     */
    const val LAYOUT_VERSION = 1L

    fun encodeLayout(layout: ChatListLayout, scopeOf: (String) -> String?, savedAtMs: Long): ByteArray = encode(
        buildMap<String, Any?> {
            put("v", LAYOUT_VERSION)
            put("kind", "layout")
            put("saved", savedAtMs)
            put("tab", layout.tab.id)
            // Written only when chosen; a layout saved before it existed reads as the default.
            if (layout.showAllGateways) put("all_gateways", true)
            put("gateways", layout.gateways.mapNotNull { (gatewayId, part) ->
                val scope = scopeOf(gatewayId) ?: return@mapNotNull null
                buildMap<String, Any?> {
                    put("gw", gatewayId)
                    put("scope", scope)
                    put("expanded", part.expanded.toList())
                    part.tab?.let { put("tab", it.id) }
                    part.anchor?.let { put("anchor", mapOf("tab" to it.tab, "key" to it.key, "offset" to it.offset.toLong())) }
                }
            })
        },
    )

    /** The layout, keeping only gateways whose scope is still [scopeOf]'s; `null` for another version or a bad payload. */
    fun decodeLayout(bytes: ByteArray, scopeOf: (String) -> String?): ChatListLayout? = decoding(bytes) { root ->
        if (root["v"] != LAYOUT_VERSION || root["kind"] != "layout") throw Miss
        ChatListLayout(
            tab = ChatListTab.fromSaved(root.str("tab")),
            showAllGateways = root["all_gateways"] == true,
            gateways = root.list("gateways").mapNotNull { item ->
                val o = item.obj()
                val gatewayId = o.req("gw")
                val scope = o.req("scope")
                val expanded = o.strings("expanded").takeLast(ChatListLayout.MAX_SECTIONS).toSet()
                val anchor = (o["anchor"] as? Map<*, *>)?.let {
                    ListAnchor(ChatListTab.fromSaved(it.req("tab")).id, it.req("key"), (it.long("offset") ?: 0).toInt())
                }
                val tab = o.str("tab")?.let { ChatListTab.fromSaved(it) }
                if (scopeOf(gatewayId) != scope) null else gatewayId to GatewayListLayout(expanded, anchor, tab)
            }.toMap(),
        )
    }

    /** The stored layout without [gatewayId]'s part, as written; `null` when it does not read. */
    fun layoutWithoutGateway(bytes: ByteArray, gatewayId: String): ByteArray? = decoding(bytes) { root ->
        if (root["v"] != LAYOUT_VERSION || root["kind"] != "layout") throw Miss
        val kept = root.list("gateways").filterNot { it.obj()["gw"] == gatewayId }
        encode(root.entries.associate { (key, value) -> (key as? String ?: throw Miss) to value } + ("gateways" to kept))
    }

    // MARK: - The chat on screen and unsent text

    /**
     * Its own version, as the layout's. Each chat names the scope it was saved under
     * ([chatCacheScope], from [scopeOf]) so one server's chats and text never come back under
     * another; one with no scope (its gateway was removed) is left out. Kept: the focused chat's key
     * and each chat's composer text, newest first, dropping the last until the payload fits
     * [maxBytes]. Never kept: attachments, files, anything a prompt asked for or answered.
     */
    const val RESTORE_VERSION = 1L

    fun encodeRestore(data: ChatRestoreData, scopeOf: (String) -> String?, savedAtMs: Long, maxBytes: Int): ByteArray {
        fun entry(key: ChatCacheIndex.Key, text: String?): Map<String, Any?>? {
            val scope = scopeOf(key.gatewayId) ?: return null
            return buildMap {
                put("gw", key.gatewayId)
                put("scope", scope)
                put("profile", key.profile)
                put("session", key.sessionId)
                text?.let { put("text", it) }
            }
        }
        var kept = data.drafts.entries.mapNotNull { (key, text) -> entry(key, text) }
        while (true) {
            val bytes = encode(
                buildMap {
                    put("v", RESTORE_VERSION)
                    put("kind", "restore")
                    put("saved", savedAtMs)
                    data.focus?.let { entry(it, null) }?.let { put("focus", it) }
                    put("drafts", kept)
                },
            )
            if (bytes.size <= maxBytes || kept.isEmpty()) return bytes
            kept = kept.dropLast(1)
        }
    }

    /** The data, keeping only chats whose gateway's scope is still [scopeOf]'s; `null` for another version or a bad payload. */
    fun decodeRestore(bytes: ByteArray, scopeOf: (String) -> String?): ChatRestoreData? = decoding(bytes) { root ->
        if (root["v"] != RESTORE_VERSION || root["kind"] != "restore") throw Miss
        fun key(o: Map<*, *>): ChatCacheIndex.Key? {
            val gatewayId = o.req("gw")
            if (scopeOf(gatewayId) != o.req("scope")) return null
            return ChatCacheIndex.Key(gatewayId, o.req("profile"), o.req("session"))
        }
        ChatRestoreData(
            focus = (root["focus"] as? Map<*, *>)?.let(::key),
            drafts = root.list("drafts").mapNotNull { item ->
                val o = item.obj()
                key(o)?.let { it to o.req("text") }
            }.toMap(),
        )
    }

    // MARK: - The index

    fun encodeIndex(index: ChatCacheIndex): ByteArray = encode(
        mapOf(
            "v" to VERSION, "kind" to "index",
            "layout" to index.layout,
            "restore" to index.restore,
            "lists" to index.lists.map { (gatewayId, bytes) -> mapOf("gw" to gatewayId, "bytes" to bytes) },
            "chats" to index.chats.map {
                mapOf(
                    "gw" to it.key.gatewayId, "profile" to it.key.profile, "session" to it.key.sessionId,
                    "opened" to it.openedAtMs, "bytes" to it.bytes,
                )
            },
        ),
    )

    fun decodeIndex(bytes: ByteArray): ChatCacheIndex? = decoding(bytes) { root ->
        if (root["v"] != VERSION || root["kind"] != "index") throw Miss
        ChatCacheIndex(
            layout = root.long("layout") ?: 0,
            restore = root.long("restore") ?: 0,
            lists = root.list("lists").associate { item ->
                val o = item.obj()
                o.req("gw") to (o.long("bytes") ?: 0)
            },
            chats = root.list("chats").map { item ->
                val o = item.obj()
                ChatCacheIndex.Entry(
                    ChatCacheIndex.Key(o.req("gw"), o.req("profile"), o.req("session")),
                    openedAtMs = o.long("opened") ?: 0,
                    bytes = o.long("bytes") ?: 0,
                )
            },
        )
    }

    // MARK: - Rows

    private fun groupJson(group: ProfileSessions): Map<String, Any?> = buildMap {
        put("profile", profileJson(group.profile))
        put("sessions", group.sessions.map(::summaryJson))
        if (group.messaging.isNotEmpty()) put("messaging", group.messaging.map(::summaryJson))
    }

    private fun parseGroup(o: Map<*, *>): ProfileSessions = ProfileSessions(
        profile = parseProfile(o["profile"].obj()),
        sessions = o.list("sessions").map { parseSummary(it.obj()) },
        error = null,
        messaging = o.list("messaging").map { parseSummary(it.obj()) },
        messagingError = null,
    )

    /** What a row and a profile header draw; bot records and `ui_meta` stay with the live read. */
    private fun profileJson(p: ProfileSummary): Map<String, Any?> = buildMap {
        put("name", p.name)
        p.displayName?.let { put("display", it) }
        put("default", p.isDefault)
        p.model?.let { put("model", it) }
        p.provider?.let { put("provider", it) }
    }

    private fun parseProfile(o: Map<*, *>): ProfileSummary =
        ProfileSummary(o.req("name"), o.str("display"), o.bool("default"), o.str("model"), o.str("provider"))

    /** `running` is not kept: a cached row must not show a turn that ended long ago as running. */
    private fun summaryJson(s: SessionSummary): Map<String, Any?> = buildMap {
        put("id", s.sessionId)
        put("profile", s.profile)
        s.title?.let { put("title", it) }
        s.updatedAt?.let { put("updated", it.toLong()) }
        s.startedAt?.let { put("started", it.toLong()) }
        put("count", s.messageCount.toLong())
        s.preview?.let { put("preview", it) }
        s.model?.let { put("model", it) }
        s.source?.let { put("source", it) }
        s.lineageRootId?.let { put("lineage", it) }
        s.chatId?.let { put("chatId", it) }
        s.chatType?.let { put("chatType", it) }
        s.chatName?.let { put("chatName", it) }
        s.threadId?.let { put("threadId", it) }
        s.threadName?.let { put("threadName", it) }
        if (s.pinned) put("pinned", true)
        if (s.unread) put("unread", true)
    }

    private fun parseSummary(o: Map<*, *>): SessionSummary = SessionSummary(
        sessionId = o.req("id"),
        profile = o.req("profile"),
        title = o.str("title"),
        updatedAt = o.long("updated")?.toULong(),
        startedAt = o.long("started")?.toULong(),
        messageCount = (o.long("count") ?: 0).toUInt(),
        running = false,
        preview = o.str("preview"),
        model = o.str("model"),
        source = o.str("source"),
        lineageRootId = o.str("lineage"),
        chatId = o.str("chatId"),
        chatType = o.str("chatType"),
        chatName = o.str("chatName"),
        threadId = o.str("threadId"),
        threadName = o.str("threadName"),
        pinned = o.bool("pinned"),
        unread = o.bool("unread"),
    )

    // MARK: - Timeline entries

    private fun entryJson(entry: TimelineEntry): Map<String, Any?> = when (entry) {
        is ChatMessage -> buildMap {
            put("t", "message")
            put("id", entry.id)
            put("role", if (entry.role == ChatMessage.Role.User) "user" else "assistant")
            put("text", entry.text)
            entry.reasoning?.let { put("reasoning", it) }
            entry.operatorName?.let { put("operator", it) }
            if (entry.attachments.isNotEmpty()) put("attachments", entry.attachments)
            putFinite("date", entry.date)
            entry.rowId?.let { put("row", it) }
            if (entry.files.isNotEmpty()) {
                put("files", entry.files.map { mapOf("path" to it.path, "name" to it.name, "kind" to it.kind.name) })
            }
        }
        is ToolCall -> buildMap {
            put("t", "tool")
            put("id", entry.id)
            put("toolId", entry.toolId)
            put("name", entry.name)
            put("args", entry.arguments)
            entry.context?.let { put("context", it) }
            entry.preview?.let { put("preview", it) }
            entry.progressMessage?.let { put("progress", it) }
            entry.percent?.let { putFinite("percent", it) }
            entry.output?.let { put("output", it) }
            entry.summary?.let { put("summary", it) }
            entry.inlineDiff?.let { put("diff", it) }
            entry.todos?.let { todos -> put("todos", todos.map { mapOf("id" to it.id, "content" to it.content, "status" to it.status) }) }
            put("status", if (entry.status == ToolCall.Status.Interrupted) "interrupted" else "completed")
            putFinite("started", entry.startedAt)
            entry.finishedAt?.let { putFinite("finished", it) }
            entry.reportedDuration?.let { putFinite("duration", it) }
            if (entry.resultNotStored) put("notStored", true)
        }
        is ApprovalRequest -> mapOf(
            "t" to "approval", "prompt" to entry.promptId, "command" to entry.command,
            "description" to entry.description, "choices" to entry.choices, "resolution" to entry.resolution,
            "generation" to entry.executionGeneration, "occurrence" to entry.occurrence,
        )
        is ClarifyRequest -> buildMap {
            put("t", "clarify")
            put("request", entry.requestId)
            put(
                "questions",
                entry.questions.map { mapOf("qid" to it.qid, "question" to it.question, "choices" to it.choices, "multi" to it.multiSelect) },
            )
            put("batch", entry.batch)
            if (entry.locked.isNotEmpty()) put("locked", entry.locked)
            put(
                "resolution",
                when (val resolution = entry.resolution) {
                    is ClarifyRequest.Resolution.Submitted -> mapOf("answers" to resolution.answers)
                    ClarifyRequest.Resolution.Cancelled -> "cancelled"
                    ClarifyRequest.Resolution.Settled, null -> "settled"
                },
            )
        }
        is SideTaskAnswer -> buildMap {
            put("t", "side")
            put("id", entry.id)
            put("kind", entry.kind)
            put("task", entry.taskId)
            entry.question?.let { put("question", it) }
            put("text", entry.text)
            putFinite("date", entry.date)
        }
        is Notice -> buildMap {
            put("t", "notice")
            put("id", entry.id)
            put("kind", entry.kind.name.lowercase())
            put("text", entry.text)
            entry.failure?.let { put("failure", encodeTurnFailure(it)) }
        }
    }

    private fun parseEntry(o: Map<*, *>, ref: SessionRef): TimelineEntry = when (o["t"]) {
        "message" -> ChatMessage(
            role = when (o["role"]) {
                "user" -> ChatMessage.Role.User
                "assistant" -> ChatMessage.Role.Assistant
                else -> throw Miss
            },
            text = o.req("text"),
            reasoning = o.str("reasoning"),
            operatorName = o.str("operator"),
            attachments = o.strings("attachments"),
            date = o.double("date") ?: 0.0,
            rowId = o.long("row"),
            files = o.list("files").map { item ->
                val f = item.obj()
                MessageFile(f.req("path"), f.req("name"), MessageFileKind.entries.firstOrNull { it.name == f["kind"] } ?: throw Miss)
            },
            id = o.req("id"),
        )
        "tool" -> ToolCall(
            id = o.req("id"),
            toolId = o.req("toolId"),
            name = o.req("name"),
            arguments = o.req("args"),
            context = o.str("context"),
            preview = o.str("preview"),
            progressMessage = o.str("progress"),
            percent = o.double("percent"),
            output = o.str("output"),
            summary = o.str("summary"),
            inlineDiff = o.str("diff"),
            todos = (o["todos"] as? List<*>)?.map { item ->
                val t = item.obj()
                TodoItem(t.req("id"), t.req("content"), t.req("status"))
            },
            status = when (o["status"]) {
                "completed" -> ToolCall.Status.Completed
                "interrupted" -> ToolCall.Status.Interrupted
                else -> throw Miss
            },
            startedAt = o.double("started") ?: 0.0,
            finishedAt = o.double("finished"),
            reportedDuration = o.double("duration"),
            resultNotStored = o.bool("notStored"),
        )
        "approval" -> ApprovalRequest(
            ref, o.req("prompt"), o.req("command"), o.req("description"), o.strings("choices"),
            resolution = o.req("resolution"), executionGeneration = o.long("generation"),
            occurrence = o.long("occurrence")?.toInt() ?: 0,
        )
        "clarify" -> ClarifyRequest(
            ref = ref,
            requestId = o.req("request"),
            questions = o.list("questions").map { item ->
                val q = item.obj()
                ClarifyQuestion(q.req("qid"), q.req("question"), q.strings("choices"), q.bool("multi"))
            },
            batch = o.bool("batch"),
            locked = o.stringMap("locked"),
            resolution = when (val resolution = o["resolution"]) {
                "cancelled" -> ClarifyRequest.Resolution.Cancelled
                "settled" -> ClarifyRequest.Resolution.Settled
                is Map<*, *> -> ClarifyRequest.Resolution.Submitted(resolution.stringMap("answers"))
                else -> throw Miss
            },
        )
        "side" -> SideTaskAnswer(
            kind = o.req("kind"), taskId = o.req("task"), question = o.str("question"), text = o.req("text"),
            date = o.double("date") ?: 0.0, id = o.req("id"),
        )
        "notice" -> Notice(
            failure = o.str("failure")?.let { decodeTurnFailure(it) },
            kind = Notice.Kind.entries.firstOrNull { it.name.lowercase() == o["kind"] } ?: throw Miss,
            text = o.req("text"),
            id = o.req("id"),
        )
        else -> throw Miss
    }

    // MARK: - JSON plumbing

    private const val ENTRIES_FRAME = ",\"entries\":[]}"

    private fun encode(value: Map<String, Any?>): ByteArray = SettingsJson.write(value).toByteArray(Charsets.UTF_8)

    /** [block] over the payload's root object; any failure is a miss. */
    private inline fun <T> decoding(bytes: ByteArray, block: (Map<*, *>) -> T): T? = try {
        block(SettingsJson.parse(String(bytes, Charsets.UTF_8)).obj())
    } catch (_: Throwable) {
        null
    }

    private fun Map<*, *>.expect(kind: String, scope: String) {
        if (this["v"] != VERSION || this["kind"] != kind || this["scope"] != scope) throw Miss
    }

    private fun Any?.obj(): Map<*, *> = this as? Map<*, *> ?: throw Miss
    private fun Map<*, *>.req(key: String): String = this[key] as? String ?: throw Miss
    private fun Map<*, *>.str(key: String): String? = this[key] as? String
    private fun Map<*, *>.long(key: String): Long? = (this[key] as? Number)?.toLong()
    private fun Map<*, *>.double(key: String): Double? = (this[key] as? Number)?.toDouble()
    private fun Map<*, *>.bool(key: String): Boolean = this[key] as? Boolean ?: false
    private fun Map<*, *>.list(key: String): List<*> = this[key] as? List<*> ?: emptyList<Any?>()
    private fun Map<*, *>.strings(key: String): List<String> = list(key).map { it as? String ?: throw Miss }
    private fun Map<*, *>.stringMap(key: String): Map<String, String> =
        (this[key] as? Map<*, *>)?.entries?.associate { (k, v) -> (k as? String ?: throw Miss) to (v as? String ?: throw Miss) }
            ?: emptyMap()

    /** A JSON number for [value]; NaN and the infinities have none and are left out. */
    private fun MutableMap<String, Any?>.putFinite(key: String, value: Double) {
        if (value.isFinite()) put(key, value)
    }

    private fun utf8Length(text: String): Int {
        var bytes = 0
        var i = 0
        while (i < text.length) {
            val c = text[i]
            bytes += when {
                c.code < 0x80 -> 1
                c.code < 0x800 -> 2
                Character.isHighSurrogate(c) && i + 1 < text.length && Character.isLowSurrogate(text[i + 1]) -> {
                    i++
                    4
                }
                else -> 3
            }
            i++
        }
        return bytes
    }
}

/**
 * What the cache may keep of an entry: never a request still waiting for an answer, and never a
 * tool call still running (it would spin forever in a copy that no live event updates).
 */
internal val TimelineEntry.isCacheable: Boolean
    get() = when (this) {
        is ApprovalRequest, is ClarifyRequest -> !isPendingRequest
        is ToolCall -> status != ToolCall.Status.Running
        else -> true
    }
