package tech.route.angelos.android.model

/**
 * The navigation bar's tabs, in the order the bar and the rail show them (ANDROID-PLAN §4.2):
 * Chats and Settings. Capabilities and Command Center, once tabs of their own, open from
 * Settings' Capabilities and Status & usage rows ([AppDestination.underSettings]).
 */
enum class TopLevelDestination {
    /** Sessions per gateway, with messaging conversations, cron jobs and projects. */
    Chats,

    Settings,
    ;

    /** The screen this tab shows. */
    val destination: AppDestination
        get() = when (this) {
            Chats -> AppDestination.Chats
            Settings -> AppDestination.Settings
        }

    companion object {
        /** Where the app opens, and where Back from another tab returns to. */
        val start = Chats
    }
}

/**
 * Every screen the app's back stack holds: the top-level screens, and the two that open from
 * Settings' rows. The saved back stack stores their names ([restoreBackStack]).
 */
enum class AppDestination {
    Chats,
    /** Legacy route for the Bots pane inside Chats. */
    Bots,
    Settings,

    /** Skills, plugins, connectors and tools: Settings ▸ Capabilities. */
    Capabilities,

    /** Status, logs, analytics, the agents tree, session import: Settings ▸ Status & usage. */
    CommandCenter,
    ;

    /** The tab selected while this is on screen. */
    val tab: TopLevelDestination
        get() = when (this) {
            Chats, Bots -> TopLevelDestination.Chats
            Settings, Capabilities, CommandCenter -> TopLevelDestination.Settings
        }

    /** Where Back from here goes: Settings for the screens under it, the start for the other tabs. */
    val parent: AppDestination?
        get() = when (this) {
            Chats -> null
            /** Legacy route for the Bots pane inside Chats. */
    Bots, Settings -> TopLevelDestination.start.destination
            Capabilities, CommandCenter -> Settings
        }

    companion object {
        /** The screens Settings' rows open (Capabilities; Status & usage), in the order it lists them. */
        val underSettings: List<AppDestination> = listOf(Capabilities, CommandCenter)

        /**
         * The back stack once [destination] is chosen (a tab, the palette, a shortcut, a Settings
         * row): the start, then each parent down to [destination]. Back therefore steps up to
         * Settings from the screens under it, then to the start, and Back there leaves the app.
         */
        fun backStackTo(destination: AppDestination): List<AppDestination> =
            generateSequence(destination) { it.parent }.toList().asReversed()

        fun backStackTo(tab: TopLevelDestination): List<AppDestination> = backStackTo(tab.destination)

        /**
         * A saved back stack (destination names) as this build lays it out. Names it does not know
         * are skipped, and the stack is rebuilt from the last one it does: a stack saved when
         * Capabilities or Command Center were tabs (`Chats, CommandCenter`) comes back under
         * Settings (`Chats, Settings, CommandCenter`). Nothing usable restores the start.
         */
        fun restoreBackStack(names: List<String>): List<AppDestination> {
            val top = names.asReversed().firstNotNullOfOrNull { name -> entries.firstOrNull { it.name == name } }
            return backStackTo(top ?: TopLevelDestination.start.destination)
        }
    }
}
