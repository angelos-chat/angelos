package tech.route.angelos.android.model

/** Presentation of app action results, matching the desktop notice policy. */
enum class AppNoticeStyle {
    Success,
    Info;

    companion object {
        fun classify(message: String): AppNoticeStyle {
            val text = message.trim().lowercase()
            return if (text.contains("already deleted") || text.contains("already exited") ||
                text.contains("already finished") || text.startsWith("nothing to ") ||
                text.contains("no longer takes") || text.contains("does not reset") ||
                text.startsWith("create a bot first")
            ) Info else Success
        }
    }
}
