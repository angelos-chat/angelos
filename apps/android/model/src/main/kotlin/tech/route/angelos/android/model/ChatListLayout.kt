package tech.route.angelos.android.model

/**
 * Where the Chats list was left (Build 13): the tab, every gateway's open sections and the row at
 * the top of the list. Kept in the chat cache's `layout` slot ([ChatCacheCodec.encodeLayout]),
 * sealed like the lists, since a section's key carries profile and project names.
 */
data class ChatListLayout(
    /** The previous layout's shared selection, also used before a gateway is configured. */
    val tab: ChatListTab = ChatListTab.Chats,
    val gateways: Map<String, GatewayListLayout> = emptyMap(),
    /**
     * "All gateways" is chosen: the list and the Bots tab stack every gateway instead of showing
     * the active one (`sidebarShowsAllGateways`). Not any one gateway's, so it outlives them all.
     */
    val showAllGateways: Boolean = false,
) {
    fun tabFor(gatewayId: String?): ChatListTab = gatewayId?.let { gateways[it]?.tab } ?: tab

    fun selected(gatewayId: String?, tab: ChatListTab): ChatListLayout {
        if (gatewayId == null) return copy(tab = tab)
        val current = gateways[gatewayId] ?: GatewayListLayout()
        return copy(gateways = gateways + (gatewayId to current.copy(tab = tab)))
    }

    fun expanded(gatewayId: String): Set<String> = gateways[gatewayId]?.expanded.orEmpty()

    /** [key] opened, or closed when it was open. The newest [MAX_SECTIONS] are kept. */
    fun toggled(gatewayId: String, key: String): ChatListLayout {
        val current = gateways[gatewayId] ?: GatewayListLayout()
        val expanded = if (key in current.expanded) current.expanded - key else (current.expanded + key).toList().takeLast(MAX_SECTIONS).toSet()
        return copy(gateways = gateways + (gatewayId to current.copy(expanded = expanded)))
    }

    fun anchored(gatewayId: String, anchor: ListAnchor?): ChatListLayout {
        val current = gateways[gatewayId] ?: GatewayListLayout()
        if (current.anchor == anchor) return this
        return copy(gateways = gateways + (gatewayId to current.copy(anchor = anchor)))
    }

    fun withoutGateway(gatewayId: String): ChatListLayout =
        if (gatewayId in gateways) copy(gateways = gateways - gatewayId) else this

    companion object {
        /** Open sections kept per gateway; a key that names nothing any more simply matches nothing. */
        const val MAX_SECTIONS = 64
    }
}

/** One gateway's part of [ChatListLayout]. */
data class GatewayListLayout(
    /** The sections open (their list keys: Projects, Scheduled, a profile's). */
    val expanded: Set<String> = emptySet(),
    /** The row at the top while this gateway was the active one. */
    val anchor: ListAnchor? = null,
    val tab: ChatListTab? = null,
)

/** The list's first visible row on [tab] and how far it was scrolled past, in pixels: a best effort. */
data class ListAnchor(val tab: String, val key: String, val offset: Int)
