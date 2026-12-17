package tech.route.angelos.android.model

import tech.route.angelos.android.core.HermesException
import tech.route.angelos.android.core.ProfileSessions
import tech.route.angelos.android.core.ProfileSummary
import tech.route.angelos.android.core.SessionSummary
import tech.route.angelos.android.core.SubagentRosterSession
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder

/**
 * JVM port of `Batch9AgentsTerminalTests.swift`: the nested subagent delegation tree and the
 * bounded agent terminal output stream.
 */
class Batch9AgentsTerminalTests {
    @get:Rule
    val directory = TemporaryFolder()

    private fun row(id: String, parent: String? = null) =
        SubagentRow(id = id, parentId = parent, goal = id, status = "running")

    @Test
    fun delegationTreeGroupsRootsAndIndentsChildrenWithoutDroppingCycles() {
        railWithModel(directory) { _, fake, model ->
            val ref = railOpenSession(model, fake, "s1")
            val rail = model.chat.rail

            fun ev(id: String, parent: String? = null, delegation: String? = null, depth: UInt? = null, status: String = "running") =
                subagentUpdate(id, parent, delegation, depth, taskCount = if (delegation == null) 1u else 2u, status = status)

            // Batch root r1 + child c1 + grandchild gc1, parallel root r2 in the same batch, plus standalone solo.
            rail.onSessionEvent(ref, tech.route.angelos.android.core.SessionEvent.Subagent("subagent.start", ev("r1", delegation = "del-1", depth = 0u)))
            rail.onSessionEvent(ref, tech.route.angelos.android.core.SessionEvent.Subagent("subagent.start", ev("c1", parent = "r1", delegation = "del-1", depth = 1u)))
            rail.onSessionEvent(ref, tech.route.angelos.android.core.SessionEvent.Subagent("subagent.start", ev("gc1", parent = "c1", delegation = "del-1", depth = 2u)))
            rail.onSessionEvent(ref, tech.route.angelos.android.core.SessionEvent.Subagent("subagent.complete", ev("r2", delegation = "del-1", depth = 0u, status = "completed")))
            rail.onSessionEvent(ref, tech.route.angelos.android.core.SessionEvent.Subagent("subagent.start", ev("solo", delegation = null, depth = null)))

            val rows = rail.state.value.activity[ref]!!.subagents
            val clusters = DelegationCluster.group(rows)
            assertEquals(2, clusters.size)
            assertTrue(clusters[0].isBatch)
            assertEquals("del-1", clusters[0].delegationId)
            assertEquals(listOf("r1:0", "c1:1", "gc1:2", "r2:0"), clusters[0].nodes.map { "${it.row.id}:${it.level}" })
            assertEquals(3, clusters[0].activeCount)
            assertEquals(1, clusters[0].completedCount)

            assertFalse(clusters[1].isBatch)
            assertEquals(listOf("solo:0"), clusters[1].nodes.map { "${it.row.id}:${it.level}" })

            // Cycle safety: a mutual parentId cycle still emits both nodes.
            val cycle = DelegationCluster.group(listOf(row("x", "y"), row("y", "x")))
            assertEquals(setOf("x", "y"), cycle.flatMap { c -> c.nodes.map { it.row.id } }.toSet())
        }
    }

    @Test
    fun agentTerminalBufferHandlesLiveChunksSeedResetEvictionAndClose() {
        var buf = AgentTerminalStreamBuffer()

        // Polled snapshot merges growing tails across polls without live chunks, preserves live
        // suffixes without duplicating, and resets when a rolling tail slides past the prior snapshot.
        buf = buf.seed("p-poll", "pytest", "step 1\n", running = true)
        assertEquals("$ pytest\r\nstep 1\n", buf.snapshot("p-poll")?.content)

        buf = buf.seed("p-poll", "pytest", "step 1\nstep 2\n", running = true)
        assertEquals("$ pytest\r\nstep 1\nstep 2\n", buf.snapshot("p-poll")?.content)

        // Duplicate poll is a no-op; live tail matching poll suffix avoids double-appending.
        buf = buf.seed("p-poll", "pytest", "step 1\nstep 2\n", running = true)
        buf = buf.append("p-poll", "step 3\n")
        buf = buf.seed("p-poll", "pytest", "step 1\nstep 2\nstep 3\n", running = true)
        assertEquals("$ pytest\r\nstep 1\nstep 2\nstep 3\n", buf.snapshot("p-poll")?.content)

        // Rolling tail that slid past `previous` resets cleanly to `$ cmd` + new tail.
        buf = buf.seed("p-poll", "pytest", "step 4\nstep 5\n", running = false)
        assertEquals("$ pytest\r\nstep 4\nstep 5\n", buf.snapshot("p-poll")?.content)
        assertTrue(buf.isClosed("p-poll"))

        // Live-first stream is not clobbered when a poll matches its trailing output.
        buf = buf.append("p-live", "prefix-line\r\ndelta-1\r\n")
        buf = buf.seed("p-live", "echo hi", "delta-1\r\n", running = true)
        assertEquals("prefix-line\r\ndelta-1\r\n", buf.snapshot("p-live")?.content)

        buf = buf.seed("p-cold", "ls -la", "total 4", running = false)
        assertEquals("$ ls -la\r\ntotal 4", buf.snapshot("p-cold")?.content)
        assertTrue(buf.isClosed("p-cold"))

        // ESC c resets the buffer to the suffix after the final reset marker.
        buf = buf.append("p-live", "old\u001Bcnew-1\u001Bcclean-screen")
        assertEquals("clean-screen", buf.snapshot("p-live")?.content)

        // Per-process 256k char cap keeps the tail.
        val huge = "a".repeat(AgentTerminalStreamBuffer.MAX_PROCESS_CHARS + 50) + "TAIL"
        buf = buf.append("p-cap", huge)
        val capped = buf.snapshot("p-cap")!!.content
        assertEquals(AgentTerminalStreamBuffer.MAX_PROCESS_CHARS, capped.length)
        assertTrue(capped.endsWith("TAIL"))

        // Total process count (24) and total char budget (2M) evict oldest streams, keeping the newest.
        for (i in 0 until 28) buf = buf.append("bulk-$i", "x".repeat(100_000))
        assertTrue(buf.streams.size <= AgentTerminalStreamBuffer.MAX_PROCESSES)
        assertTrue(buf.totalChars <= AgentTerminalStreamBuffer.MAX_TOTAL_CHARS)
        assertNull("oldest stream was evicted", buf.snapshot("bulk-0"))
        assertNotNull("newest stream survived", buf.snapshot("bulk-27"))

        // Integration through the controller: a polled tail grows across two refreshes with no live
        // chunk, then a live chunk appends on top cleanly.
        railWithModel(directory) { _, fake, model ->
            val ref = railOpenSession(model, fake, "s1")
            val rail = model.chat.rail
            val target = rail.railTarget(ref)!!
            fun proc(tail: String) = fakeProcess("p1").copy(outputTail = tail)
            fake.processes["s1"] = listOf(proc("line 1\n"))
            rail.refreshProcesses(target)
            assertEquals("$ npm run p1\r\nline 1\n", rail.state.value.activity[ref]?.terminalStreams?.snapshot("p1")?.content)

            fake.processes["s1"] = listOf(proc("line 1\nline 1b\n"))
            rail.refreshProcesses(target)
            assertEquals("$ npm run p1\r\nline 1\nline 1b\n", rail.state.value.activity[ref]?.terminalStreams?.snapshot("p1")?.content)

            rail.onSessionEvent(ref, tech.route.angelos.android.core.SessionEvent.AgentTerminalOutput("p1", "line 2\n"))
            assertEquals(
                "$ npm run p1\r\nline 1\nline 1b\nline 2\n",
                rail.state.value.activity[ref]?.terminalStreams?.displayText("p1", ""),
            )
            rail.onSessionEvent(ref, tech.route.angelos.android.core.SessionEvent.TerminalClose("p1"))
            assertTrue(rail.state.value.activity[ref]?.terminalStreams?.isClosed("p1") ?: false)
        }
    }

    @Test
    fun agentTerminalBufferMergeGapFillAndRepeatedTails() {
        // Case 1: poll `A\n`, live `B\n`, lost `C\n`, poll `A\nB\nC\n` appends only `C\n` (no duplicate `B\n`).
        var gap = AgentTerminalStreamBuffer()
        gap = gap.seed("p-gap", "c", "A\n", running = true)
        gap = gap.append("p-gap", "B\n")
        gap = gap.seed("p-gap", "c", "A\nB\nC\n", running = true)
        assertEquals("$ c\r\nA\nB\nC\n", gap.snapshot("p-gap")?.content)

        // Case 2: repeated `tick\n` tails without live chunks grow cleanly across polls.
        var rep = AgentTerminalStreamBuffer()
        rep = rep.seed("p-rep", "c", "tick\n", running = true)
        rep = rep.seed("p-rep", "c", "tick\ntick\n", running = true)
        rep = rep.seed("p-rep", "c", "tick\ntick\ntick\n", running = true)
        assertEquals("$ c\r\ntick\ntick\ntick\n", rep.snapshot("p-rep")?.content)
    }

    @Test
    fun globalAgentRosterRefreshesOpensSessionAndMapsOldGatewayError() {
        railWithModel(directory) { _, fake, model ->
            val rail = model.chat.rail
            fake.sidebarRows = mapOf(
                "g1" to listOf(
                    ProfileSessions(
                        ProfileSummary("work", null, true, null, null),
                        listOf(SessionSummary("s-work", "work", "Worker Run", 1u, null, 0u, false, null, null, "gui")),
                        null,
                    ),
                ),
            )
            model.chat.refresh("g1").join()
            fake.globalAgentRoster["g1"] = listOf(SubagentRosterSession("s-work", 2u, 1u))

            rail.refreshGlobalAgentRoster("g1", "work")
            assertEquals(listOf("subagentGlobalRoster g1 work"), fake.calls("subagentGlobalRoster"))
            assertEquals(listOf(SubagentRosterSession("s-work", 2u, 1u)), rail.state.value.globalAgents["g1"]?.value)

            model.chat.openGlobalRosterSession("g1", "s-work", "default").join()
            val opened = model.chat.sessions.value[SessionRef("g1", "s-work")]
            assertEquals("work", opened?.profile)

            fake.fail["subagentGlobalRoster"] =
                HermesException.Unavailable("This gateway is too old to list the global agent roster.")
            rail.refreshGlobalAgentRoster("g1")
            assertEquals(
                "This gateway is too old to list the global agent roster.",
                rail.state.value.globalAgents["g1"]?.error,
            )
        }
    }
}
