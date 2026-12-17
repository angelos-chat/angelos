package tech.route.angelos.android.model

import tech.route.angelos.android.core.latestReasoningLine

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class ToolDisplayTest {
    @Test
    fun aCommandLineIsItsFirstLineWithAPromptForShell() {
        assertEquals("$ set -u; ls", ToolDisplay.commandLine("set -u; ls\necho done", shell = true))
        assertEquals("print(1)", ToolDisplay.commandLine("print(1)\nprint(2)", shell = false))
        assertEquals("$ make", ToolDisplay.commandLine("\n  make  \n", shell = true))
    }

    @Test
    fun argumentsPreviewAsTheirValuesNotEscapedJson() {
        assertEquals(
            "/tmp/shot.png · What is on screen?",
            ToolDisplay.argumentPreview("""{"image_url":"/tmp/shot.png","question":"What is on screen?\nBe brief"}"""),
        )
        assertEquals("3 · true", ToolDisplay.argumentPreview("""{"limit":3,"nested":{"a":1},"list":[1],"all":true}"""))
        // Not an object: flattened as it is (macOS `argumentPreview`).
        assertEquals("plain text args", ToolDisplay.argumentPreview("plain text\nargs"))
        assertNull(ToolDisplay.argumentPreview("{}"))
        assertNull(ToolDisplay.argumentPreview("  "))
        assertNull(ToolDisplay.argumentPreview("""{"nested":{"a":1}}"""))
        assertEquals(160, requireNotNull(ToolDisplay.argumentPreview("""{"q":"${"x".repeat(500)}"}""")).length)
    }

    @Test
    fun wellKnownToolsHaveAPhraseAndOthersReadAsWords() {
        assertEquals(ToolDisplay.KnownTool.AnalyzeImage, ToolDisplay.knownTool("vision_analyze"))
        assertEquals(ToolDisplay.KnownTool.Browser, ToolDisplay.knownTool("browser_click"))
        assertEquals(ToolDisplay.KnownTool.EditFile, ToolDisplay.knownTool("patch"))
        assertNull(ToolDisplay.knownTool("terminal"))
        assertNull(ToolDisplay.knownTool("ha_call_service"))
        assertEquals("Ha call service", ToolDisplay.humanName("ha_call_service"))
        assertEquals("Mcp github list issues", ToolDisplay.humanName("mcp__github.list-issues"))
        assertEquals("Tool", ToolDisplay.humanName("  ", fallback = "Tool"))
    }

    @Test
    fun theLatestReasoningLineIsTheCoresLastNonBlankOne() {
        assertEquals("Then compare.", latestReasoningLine("First, read it.\n  Then compare.  \n\n"))
        assertEquals("", latestReasoningLine("\n \n"))
        // Only the tail is scanned, so a long stream costs the same each chunk.
        assertEquals("y".repeat(400), latestReasoningLine("x\n" + "y".repeat(1_000)))
    }
}
