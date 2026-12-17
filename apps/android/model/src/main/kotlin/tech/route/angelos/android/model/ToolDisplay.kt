package tech.route.angelos.android.model

/**
 * What a tool card shows beyond the core's `toolPresentation`: the one-line forms of a command
 * and of a generic tool's arguments (macOS `ToolCallCard.commandLine` / `argumentPreview`), and a
 * reader's name for a generic tool where the core gives its identifier.
 */
object ToolDisplay {
    /** Tools Hermes ships whose identifier reads badly as a title (`vision_analyze`). */
    enum class KnownTool {
        ReadFile, WriteFile, EditFile, SearchFiles, WebSearch, ReadWebPage, AnalyzeImage,
        GenerateImage, Browser, Todo, Memory, SearchChats, Delegate, Process, Skills,
    }

    private const val PREVIEW_LIMIT = 160

    /** `$ first line` for a shell command, the first line for code. */
    fun commandLine(command: String, shell: Boolean): String {
        val first = command.lineSequence().map { it.trim() }.firstOrNull { it.isNotEmpty() }.orEmpty()
        return if (shell) "$ $first" else first
    }

    /**
     * A generic tool's arguments on one line: the object's text, number and flag values in order
     * (`/tmp/shot.png · What is on screen?`), never the escaped JSON. Text that is not an object
     * is flattened as it is; nothing to show is `null`.
     */
    fun argumentPreview(arguments: String): String? {
        val parsed = SettingsJson.parseOrNull(arguments)
        val flat = if (parsed is Map<*, *>) {
            parsed.values.mapNotNull { value ->
                when (value) {
                    is String -> value.lineSequence().map { it.trim() }.firstOrNull { it.isNotEmpty() }
                    is Number, is Boolean -> SettingsJson.write(value)
                    else -> null
                }
            }.joinToString(" · ")
        } else {
            arguments.replace('\n', ' ').trim()
        }
        if (flat.isEmpty() || flat == "{}") return null
        return if (flat.length <= PREVIEW_LIMIT) flat else flat.take(PREVIEW_LIMIT - 1).trimEnd() + "…"
    }

    fun knownTool(name: String): KnownTool? = when (name) {
        "read_file" -> KnownTool.ReadFile
        "write_file" -> KnownTool.WriteFile
        "patch" -> KnownTool.EditFile
        "search_files" -> KnownTool.SearchFiles
        "web_search" -> KnownTool.WebSearch
        "web_extract" -> KnownTool.ReadWebPage
        "vision_analyze", "browser_vision" -> KnownTool.AnalyzeImage
        "image_generate" -> KnownTool.GenerateImage
        "todo" -> KnownTool.Todo
        "memory" -> KnownTool.Memory
        "session_search" -> KnownTool.SearchChats
        "delegate_task" -> KnownTool.Delegate
        "process" -> KnownTool.Process
        "skill_view", "skills_list", "skill_manage" -> KnownTool.Skills
        else -> if (name.startsWith("browser_")) KnownTool.Browser else null
    }

    /** An identifier as words: `ha_call_service` is "Ha call service". */
    fun humanName(name: String, fallback: String = "Tool"): String {
        val words = name.split('_', '-', '.', ' ').filter { it.isNotEmpty() }.joinToString(" ")
        return words.replaceFirstChar { it.titlecase() }.ifEmpty { fallback }
    }
}
