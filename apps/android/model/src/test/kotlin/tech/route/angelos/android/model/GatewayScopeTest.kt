package tech.route.angelos.android.model

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class GatewayScopeTest {
    private fun scoped(all: List<String>, active: String?, showAll: Boolean) = scopedGateways(all, active, showAll) { it }

    @Test
    fun withSeveralGatewaysOnlyTheActiveOneShowsUnlessAllIsChosen() {
        assertEquals(listOf("g2"), scoped(listOf("g2", "g1"), "g2", showAll = false))
        assertEquals(listOf("g1"), scoped(listOf("g2", "g1"), "g1", showAll = false))
        assertEquals(listOf("g2", "g1"), scoped(listOf("g2", "g1"), "g2", showAll = true))
    }

    @Test
    fun oneGatewayOrNoActiveOneShowsEverything() {
        assertEquals(listOf("g1"), scoped(listOf("g1"), "g1", showAll = false))
        assertEquals(listOf("g1"), scoped(listOf("g1"), null, showAll = false))
        assertEquals(listOf("g1", "g2"), scoped(listOf("g1", "g2"), null, showAll = false))
        assertEquals(listOf("g1", "g2"), scoped(listOf("g1", "g2"), "gone", showAll = false))
        assertEquals(emptyList<String>(), scoped(emptyList(), "g1", showAll = false))
    }

    @Test
    fun theAllGatewaysChoiceRoundTripsThroughTheSavedLayoutAndOlderLayoutsReadAsScoped() {
        val scopes = mapOf("g1" to "scope-1")
        val layout = ChatListLayout(showAllGateways = true, gateways = mapOf("g1" to GatewayListLayout(setOf("projects"))))
        val bytes = ChatCacheCodec.encodeLayout(layout, scopes::get, savedAtMs = 1)
        assertEquals(layout, ChatCacheCodec.decodeLayout(bytes, scopes::get))
        assertTrue(String(bytes, Charsets.UTF_8).contains("all_gateways"))

        val scoped = layout.copy(showAllGateways = false)
        val plain = ChatCacheCodec.encodeLayout(scoped, scopes::get, savedAtMs = 1)
        assertFalse(String(plain, Charsets.UTF_8).contains("all_gateways"))
        assertFalse(requireNotNull(ChatCacheCodec.decodeLayout(plain, scopes::get)).showAllGateways)

        // Forgetting a gateway keeps the choice, which belongs to none of them.
        assertTrue(layout.withoutGateway("g1").showAllGateways)
        val without = requireNotNull(ChatCacheCodec.layoutWithoutGateway(bytes, "g1"))
        assertTrue(requireNotNull(ChatCacheCodec.decodeLayout(without, scopes::get)).showAllGateways)
    }
}
