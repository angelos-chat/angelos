package tech.route.angelos.android.ui

import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Delete
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import tech.route.angelos.android.designsystem.AngelosAlertDialog
import tech.route.angelos.android.model.TrustedLinks
import tech.route.angelos.android.platform.copyToClipboard

/**
 * "Open link?": a link from a chat whose site is not trusted asks before it opens
 * ([TrustedLinks.pending]). It shows where the link goes, not its text. Open opens it once;
 * Always open trusts its site first; Copy link copies it and says so through [onNotice]; Cancel
 * closes.
 */
@Composable
internal fun OpenLinkDialog(links: TrustedLinks, onNotice: (String) -> Unit) {
    val pending by links.pending.collectAsStateWithLifecycle()
    val link = pending ?: return
    val context = LocalContext.current
    AngelosAlertDialog(
        onDismissRequest = links::dismissPending,
        modifier = Modifier.testTag("open-link"),
        title = { Text("Open link?") },
        text = {
            Text(
                link.url,
                modifier = Modifier.heightIn(max = 240.dp).verticalScroll(rememberScrollState()).testTag("open-link-url"),
            )
        },
        confirmButton = {
            Column(horizontalAlignment = Alignment.End) {
                TextButton(onClick = links::openPending, modifier = Modifier.testTag("open-link-once")) { Text("Open") }
                TextButton(onClick = links::trustPending, modifier = Modifier.testTag("open-link-always")) {
                    Text("Always open links to ${link.site}")
                }
                TextButton(
                    onClick = {
                        links.dismissPending()
                        copyToClipboard(context, "Link", link.url)
                        onNotice("Link copied.")
                    },
                    modifier = Modifier.testTag("open-link-copy"),
                ) { Text("Copy link") }
                TextButton(onClick = links::dismissPending, modifier = Modifier.testTag("open-link-cancel")) {
                    Text("Cancel")
                }
            }
        },
    )
}

/** Settings ▸ Trusted sites: the sites whose links open without asking, each with Remove. */
@Composable
internal fun TrustedSitesSection(links: TrustedLinks) {
    val sites by links.sites.collectAsStateWithLifecycle()
    Text(
        "Links to these sites open without asking. Links to other sites ask first.",
        style = MaterialTheme.typography.bodySmall,
        color = MaterialTheme.colorScheme.onSurfaceVariant,
    )
    if (sites.isEmpty()) {
        Text(
            "No trusted sites. Links ask before they open.",
            style = MaterialTheme.typography.bodyMedium,
            modifier = Modifier.testTag("trusted-sites-empty"),
        )
    }
    for (site in sites) {
        Row(Modifier.fillMaxWidth().testTag("trusted-site"), verticalAlignment = Alignment.CenterVertically) {
            Text(
                site,
                style = MaterialTheme.typography.bodyLarge,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier.weight(1f),
            )
            IconButton(onClick = { links.remove(site) }) {
                Icon(Icons.Filled.Delete, contentDescription = "Remove $site")
            }
        }
    }
}
