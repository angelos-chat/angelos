package tech.route.angelos.android

import android.app.Activity
import android.content.Context
import android.content.Intent
import android.os.Bundle

/**
 * Exported ephemeral trampoline for `hermes-p2p://pair?code=...` OS deep links (D8).
 *
 * Manifest attributes (`noHistory`, `excludeFromRecents`, `autoRemoveFromRecents`, empty
 * `taskAffinity`, `Theme.NoDisplay`) keep the incoming bearer URI out of [MainActivity]'s
 * persisted task record in Recents. This activity parses the URI via Rust core into
 * [HermesApplication.pairingInbox], launches [MainActivity] with a newly constructed explicit
 * intent carrying NO secret, URI, extras, or clip data, and unconditionally finishes in [onCreate].
 *
 * Never logs the incoming intent or URI.
 */
class PairLinkActivity : Activity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        try {
            val incoming = intent ?: return
            if ((incoming.flags and Intent.FLAG_ACTIVITY_LAUNCHED_FROM_HISTORY) != 0) {
                return
            }
            if (incoming.action != Intent.ACTION_VIEW) {
                return
            }
            val rawLink = incoming.dataString?.takeIf { it.isNotEmpty() } ?: return
            val app = application as? HermesApplication ?: return
            app.pairingInbox.submitExternalLink(
                rawLink = rawLink,
                fallbackErrorMessage = getString(R.string.gateway_p2p_invalid_link),
            )
            startActivity(mainActivityIntent(this))
        } finally {
            finish()
        }
    }

    companion object {
        /** Explicit, secret-free action sent to [MainActivity] after populating the in-memory inbox. */
        const val ACTION_OPEN_PAIRING_INBOX = "tech.route.angelos.android.action.OPEN_PAIRING_INBOX"

        fun mainActivityIntent(context: Context): Intent =
            Intent(context, MainActivity::class.java).apply {
                action = ACTION_OPEN_PAIRING_INBOX
                addFlags(
                    Intent.FLAG_ACTIVITY_NEW_TASK or
                        Intent.FLAG_ACTIVITY_CLEAR_TOP or
                        Intent.FLAG_ACTIVITY_SINGLE_TOP,
                )
            }
    }
}
