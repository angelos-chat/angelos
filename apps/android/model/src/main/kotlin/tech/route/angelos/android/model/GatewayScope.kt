package tech.route.angelos.android.model

/**
 * The gateways the Chats list and the Bots tab show: only the active one, unless "All gateways" is
 * chosen or there is just one (`SessionSidebarView.visibleGateways`, `HermesAppModel+Bots.swift:157-159`).
 * [all] keeps its order (the active gateway first); with no active gateway among them, all show.
 */
fun <T> scopedGateways(all: List<T>, activeId: String?, showAll: Boolean, idOf: (T) -> String): List<T> {
    if (showAll || all.size <= 1) return all
    val active = all.firstOrNull { idOf(it) == activeId } ?: return all
    return listOf(active)
}
