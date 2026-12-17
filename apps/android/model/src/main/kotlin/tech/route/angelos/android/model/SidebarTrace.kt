package tech.route.angelos.android.model

/** Static trace names only. The Android host supplies the platform implementation. */
interface SidebarTrace {
    /** One `sidebar` read: the profile list and every profile's rows. */
    suspend fun <T> request(block: suspend () -> T): T = block()

    /** One optional section read (projects, scheduled jobs or messaging topic names). */
    suspend fun <T> section(block: suspend () -> T): T = block()

    /** Grouping the rows into sections. Runs on the projection dispatcher, never the model's. */
    fun <T> project(block: () -> T): T = block()

    object None : SidebarTrace
}
