package tech.route.angelos.android.model

import tech.route.angelos.android.core.FsEntry
import tech.route.angelos.android.core.ProjectInfo
import tech.route.angelos.android.core.ProjectNode
import tech.route.angelos.android.core.ProjectTree
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder

/**
 * The workspace's Files and Review show only the folders of the stored project a chat belongs
 * to, never its working folder or the gateway's home folder; the
 * session panes stay for every chat.
 */
class WorkspaceProjectScopeTests {
    @get:Rule
    val directory = TemporaryFolder()

    private val scope = ProfileScope("g1", "default")

    private fun node(id: String, sessions: List<String>, isAuto: Boolean = false, isNoProject: Boolean = false) =
        ProjectNode(id, "$id label", "/srv/$id", null, null, isAuto, isNoProject, sessions.size.toUInt(), null, sessions)

    private fun info(id: String, primary: String?, vararg folders: String, archived: Boolean = false) =
        ProjectInfo(id, "$id name", primary, archived, folders.toList())

    private fun tree(vararg nodes: ProjectNode) = ProjectTree(nodes.toList(), null)

    private fun folders(id: String, vararg folders: String) = ProjectFolders(id, "$id name", folders.toList())

    // MARK: - Which project, which folders

    @Test
    fun aChatOutsideAStoredProjectHasNoFolders() {
        val projects = tree(
            node("none", listOf("plain"), isNoProject = true),
            node("repo", listOf("auto"), isAuto = true),
            node("app", listOf("inside")),
        )
        val stored = listOf(
            info("none", "/home/me", "/home/me"),
            info("repo", "/home/me/repo", "/home/me/repo"),
            info("app", "/srv/app", "/srv/app"),
        )
        assertNull(projectFolders(listOf("plain"), projects, stored))
        assertNull(projectFolders(listOf("auto"), projects, stored))
        assertNull(projectFolders(listOf("elsewhere"), projects, stored))
        assertNull(projectFolders(listOf(""), projects, stored))
        assertNull("projects not read yet", projectFolders(listOf("inside"), null, stored))
        assertNull("stored projects not read yet", projectFolders(listOf("inside"), projects, null))
        assertEquals(folders("app", "/srv/app"), projectFolders(listOf("inside"), projects, stored))
    }

    @Test
    fun theRuntimeOrTheStoredSessionIdFindsTheProject() {
        val projects = tree(node("app", listOf("stored-1")))
        val stored = listOf(info("app", "/srv/app", "/srv/app"))
        assertNotNull(projectFolders(listOf("runtime-1", "stored-1"), projects, stored))
        assertNull(projectFolders(listOf("runtime-1"), projects, stored))
    }

    @Test
    fun thePrimaryFolderLeadsWithoutBlanksOrRepeats() {
        val projects = tree(node("app", listOf("s")))
        assertEquals(
            listOf("/srv/b", "/srv/a", "/srv/c"),
            projectFolders(
                listOf("s"),
                projects,
                listOf(info("app", "/srv/b", "/srv/a", "  ", "/srv/b/", "/srv/c", "/srv/a", "")),
            )?.folders,
        )
        // No primary: the folders in their order.
        assertEquals(
            listOf("/srv/x", "/srv/y"),
            projectFolders(listOf("s"), projects, listOf(info("app", null, "/srv/x", "/srv/y")))?.folders,
        )
    }

    @Test
    fun anArchivedUnlistedOrFolderlessProjectCountsAsNone() {
        val projects = tree(node("app", listOf("s")))
        assertNull(projectFolders(listOf("s"), projects, listOf(info("app", "/srv/app", "/srv/app", archived = true))))
        assertNull(projectFolders(listOf("s"), projects, emptyList()))
        assertNull(projectFolders(listOf("s"), projects, listOf(info("app", null))))
        assertNull(projectFolders(listOf("s"), projects, listOf(info("app", " ", "", " "))))
    }

    @Test
    fun aNewChatStartsAtTheFolderHoldingItsCwdElseThePrimary() {
        val app = folders("app", "/srv/a", "/srv/b", "/srv/b/deep")
        assertEquals("/srv/b", nextProjectFolder(null, app, "/srv/b/sub"))
        assertEquals("/srv/b", nextProjectFolder(null, app, "/srv/b"))
        assertEquals("the innermost folder that holds it", "/srv/b/deep", nextProjectFolder(null, app, "/srv/b/deep/x"))
        assertEquals("segment boundaries: /srv/bb is not in /srv/b", "/srv/a", nextProjectFolder(null, app, "/srv/bb"))
        assertEquals("/srv/a", nextProjectFolder(null, app, "/tmp/other"))
        assertEquals("/srv/a", nextProjectFolder(null, app, "relative/path"))
        assertEquals("/srv/a", nextProjectFolder(null, app, null))
        assertNull(nextProjectFolder(null, null, "/srv/a"))
    }

    @Test
    fun theSameProjectKeepsItsFolderUntilTheFolderGoes() {
        val shown = ProjectRoot(folders("app", "/srv/a", "/srv/b"), "/srv/b")
        val renamed = folders("app", "/srv/a", "/srv/b").copy(name = "Renamed")
        assertEquals("/srv/b", nextProjectFolder(shown, renamed, "/srv/a"))
        assertEquals("its folder was taken out: the primary", "/srv/c", nextProjectFolder(shown, folders("app", "/srv/c", "/srv/a"), "/srv/a"))
        assertEquals(
            "moved to another project: its folder holding the cwd",
            "/srv/x",
            nextProjectFolder(shown, folders("web", "/srv/w", "/srv/x"), "/srv/x/src"),
        )
        assertNull("out of every project", nextProjectFolder(shown, null, "/srv/b"))
    }

    @Test
    fun filesAndReviewAreOfferedOnlyInAProject() {
        assertEquals(
            listOf(RailPane.Details, RailPane.Files, RailPane.Preview, RailPane.Review, RailPane.Artifacts, RailPane.Activity, RailPane.Rollback),
            RailPane.offered(SidebarMode.Sessions, inProject = true),
        )
        assertEquals(
            listOf(RailPane.Details, RailPane.Preview, RailPane.Artifacts, RailPane.Activity, RailPane.Rollback),
            RailPane.offered(SidebarMode.Sessions, inProject = false),
        )
        assertTrue(RailPane.Routines in RailPane.offered(SidebarMode.Bots, inProject = false))
    }

    @Test
    fun folderNamesAreLastSegmentsUnlessTwoShareOne() {
        assertEquals(
            listOf("/srv/a/app", "/srv/b/app", "web", "/"),
            projectFolderLabels(listOf("/srv/a/app", "/srv/b/app", "/srv/web/", "/")),
        )
    }

    // MARK: - The rail

    @Test
    fun outsideAProjectFilesAndReviewReadNothingNotEvenTheDefaultFolder() {
        railWithModel(directory) { _, fake, model ->
            fake.outsideProject += "s1"
            fake.processes["s1"] = listOf(fakeProcess("dev"))
            val ref = railOpenSession(model, fake, "s1", cwd = "/home/ana")
            val rail = model.chat.rail
            val t = rail.railTarget(ref)!!
            rail.refreshFiles(t)
            rail.refreshReview(t)
            assertNull(rail.state.value.projectRoots[ref])
            assertNull(rail.state.value.files[ref])
            assertNull(rail.state.value.reviews[ref])
            assertEquals(emptyList<String>(), fake.calls("fsList"))
            assertEquals(emptyList<String>(), fake.calls("fsDefaultCwd"))
            assertEquals(emptyList<String>(), fake.calls("fsGitRoot"))
            assertFalse(RailPane.Files in rail.railPanes)
            assertFalse(RailPane.Review in rail.railPanes)
            // The session panes work without a folder.
            assertTrue(RailPane.Activity in rail.railPanes)
            rail.refreshProcesses(t)
            assertEquals(listOf("dev"), rail.state.value.activity[ref]?.processes?.value?.map { it.processId })
        }
    }

    @Test
    fun filesAndReviewRootAtTheProjectFolderNotTheChatsCwd() {
        railWithModel(directory) { _, fake, model ->
            fake.folders["g1"] = mapOf("/srv/app" to listOf(FsEntry("a.txt", "/srv/app/a.txt", isDirectory = false)))
            val ref = railOpenSession(model, fake, "s1", cwd = "/home/ana")
            val rail = model.chat.rail
            val t = rail.railTarget(ref)!!
            rail.refreshFiles(t)
            assertEquals("/srv/app", rail.state.value.files[ref]?.rootPath)
            assertEquals(listOf("fsList g1 default /srv/app /srv/app"), fake.calls("fsList"))
            rail.refreshReview(t)
            assertEquals(listOf("fsGitRoot /srv/app"), fake.calls("fsGitRoot"))
            assertEquals(emptyList<String>(), fake.calls("fsDefaultCwd"))
            assertEquals(ProjectRoot(ProjectFolders("app", "App", listOf("/srv/app")), "/srv/app"), rail.state.value.projectRoots[ref])
            assertTrue(RailPane.Files in rail.railPanes)
        }
    }

    @Test
    fun aCwdInsideASecondaryFolderPreselectsItAndAnotherFolderCanBeChosen() {
        railWithModel(directory) { _, fake, model ->
            fake.projectPrimary = "/srv/a"
            fake.projectFolders = listOf("/srv/a", "/srv/b")
            val ref = railOpenSession(model, fake, "s1", cwd = "/srv/b/src")
            val rail = model.chat.rail
            val t = rail.railTarget(ref)!!
            rail.refreshFiles(t)
            assertEquals("/srv/b", rail.state.value.files[ref]?.rootPath)

            rail.chooseProjectFolder(t, "/srv/a")
            assertEquals("/srv/a", rail.state.value.projectRoots[ref]?.folder)
            assertNull("the old folder's tree goes", rail.state.value.files[ref])
            rail.refreshFiles(t)
            assertEquals("/srv/a", rail.state.value.files[ref]?.rootPath)
            rail.refreshReview(t)
            assertEquals("fsGitRoot /srv/a", fake.calls("fsGitRoot").last())

            rail.chooseProjectFolder(t, "/etc")
            assertEquals("a folder the project does not list is refused", "/srv/a", rail.state.value.projectRoots[ref]?.folder)
        }
    }

    @Test
    fun aRemovedFolderFallsBackToThePrimaryAndALostProjectDropsFilesAndReview() {
        railWithModel(directory) { _, fake, model ->
            fake.projectPrimary = "/srv/a"
            fake.projectFolders = listOf("/srv/a", "/srv/b")
            val ref = railOpenSession(model, fake, "s1", cwd = "/srv/b")
            val rail = model.chat.rail
            val t = rail.railTarget(ref)!!
            rail.refreshFiles(t)
            rail.refreshReview(t)
            suspend fun reread() {
                model.chat.loadProjects(scope, force = true).join()
                rail.syncProject(t)
            }

            fake.projectName = "Renamed"
            reread()
            assertEquals("Renamed", rail.state.value.projectRoots[ref]?.project?.name)
            assertEquals("a rename keeps the folder and its tree", "/srv/b", rail.state.value.files[ref]?.rootPath)

            fake.projectFolders = listOf("/srv/a")
            reread()
            assertEquals("/srv/a", rail.state.value.projectRoots[ref]?.folder)
            assertNull(rail.state.value.files[ref])
            assertNull(rail.state.value.reviews[ref])
            rail.refreshFiles(t)
            assertEquals("/srv/a", rail.state.value.files[ref]?.rootPath)

            fake.projectArchived = true
            reread()
            assertNull(rail.state.value.projectRoots[ref])
            assertNull(rail.state.value.files[ref])
            assertFalse(RailPane.Files in rail.railPanes)

            fake.projectArchived = false
            reread()
            assertEquals("/srv/a", rail.state.value.projectRoots[ref]?.folder)

            fake.outsideProject += "s1"
            reread()
            assertNull("moved out of the project", rail.state.value.projectRoots[ref])
        }
    }

    @Test
    fun aChatTheTreeDoesNotListYetReadsTheProjectsAgainOnce() {
        railWithModel(directory) { _, fake, model ->
            val rail = model.chat.rail
            val first = railOpenSession(model, fake, "s1")
            rail.refreshFiles(rail.railTarget(first)!!)
            val reads = fake.projectTreeReads

            // Made after the tree was read: one more read finds it.
            val second = railOpenSession(model, fake, "s2")
            rail.refreshFiles(rail.railTarget(second)!!)
            assertEquals("/srv/app", rail.state.value.files[second]?.rootPath)
            assertEquals(reads + 1, fake.projectTreeReads)

            // One the gateway never lists: read again once, not on every refresh.
            fake.unlisted += "s3"
            val third = railOpenSession(model, fake, "s3")
            rail.refreshFiles(rail.railTarget(third)!!)
            rail.refreshFiles(rail.railTarget(third)!!)
            assertNull(rail.state.value.files[third])
            assertEquals(reads + 2, fake.projectTreeReads)
        }
    }
}
