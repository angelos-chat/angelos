package tech.route.angelos.android.ui

import androidx.compose.material3.lightColorScheme
import androidx.compose.ui.text.LinkAnnotation
import tech.route.angelos.android.core.GatewayConfig
import tech.route.angelos.android.core.resolvePreviewTarget
import tech.route.angelos.android.model.InMemoryPreferences
import tech.route.angelos.android.model.TrustedLinks
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertSame
import org.junit.Assert.assertTrue
import org.junit.Test

class ChatMarkdownTest {
    @Test
    fun formatsBlocksAndInlineText() {
        val blocks = ChatMarkdown().update(
            "# Status\n\nA **strong** and *quiet* `value`.\n\n- First\n  2. Nested\n> Quoted",
            final = true,
        )
        assertEquals(listOf(
            MarkdownKind.Heading, MarkdownKind.Paragraph, MarkdownKind.ListItem,
            MarkdownKind.ListItem, MarkdownKind.Quote,
        ), blocks.map { it.kind })
        assertEquals(1, blocks.first().level)
        assertEquals("•", blocks[2].marker)
        assertEquals("2.", blocks[3].marker)
        assertEquals(2, blocks[3].level)
        val inline = blocks[1].inline
        assertEquals("A strong and quiet value.", inline.joinToString("") { it.text })
        assertEquals("strong", inline.single { it.bold }.text)
        assertEquals("quiet", inline.single { it.italic }.text)
        assertEquals("value", inline.single { it.code }.text)
    }

    @Test
    fun nestedEmphasisKeepsCodeDelimitersLiteral() {
        val spans = ChatMarkdown().update("*italic **nested** and `*`*", final = true).single().inline
        assertEquals("italic nested and *", spans.joinToString("") { it.text })
        assertTrue(spans.all { it.italic })
        assertEquals("nested", spans.single { it.bold }.text)
        assertEquals("*", spans.single { it.code }.text)
    }

    @Test
    fun permitsOnlyExplicitHttpLinksAndTreatsHtmlAndImagesAsText() {
        val document = """[good](https://example.test/a_(b)) [also](HTTP://example.test)
            |[script](javascript:alert(1)) [file](file:///tmp/a) [app](intent://x)
            |[call](tel:+15551234567) [sms](sms:+15551234567) [shortcut](shortcuts://run)
            |[relative](//example.test) [bad](https:///x) [bad2](http:///etc/passwd)
            |[creds](https://user@example.test) [emptyuser](https://@example.test/)
            |![preview](https://example.test/pixel.png) <img src="https://example.test/pixel.png">
            |\[escaped](https://example.test) `[code](https://example.test)`""".trimMargin()
        val spans = ChatMarkdown().update(document, final = true).single().inline
        assertEquals(listOf("https://example.test/a_(b)", "HTTP://example.test"), spans.mapNotNull { it.url })
        assertTrue(spans.joinToString("") { it.text }.contains("preview <img src="))
    }

    @Test
    fun keepsSettledBlocksAndOnlyEnablesCopyWhenFenceIsClosedOrReplyIsFinal() {
        val markdown = ChatMarkdown()
        val prefix = "## Results\n\nA **settled** paragraph.\n\n"
        val partial = markdown.update(prefix + "````kotlin\n  println(42)\n```")
        assertEquals(MarkdownKind.Code, partial.last().kind)
        assertFalse(partial.last().copyable)
        val completed = markdown.update(prefix + "````kotlin\n  println(42)\n````\n")
        assertSame(partial.first(), completed.first())
        assertSame(partial[1], completed[1])
        assertTrue(completed.last().copyable)
        assertEquals("  println(42)\n", completed.last().text)
        assertSame(completed.last(), markdown.update(prefix + "````kotlin\n  println(42)\n````\n", final = true).last())

        val unclosed = "~~~sh\n  echo hi"
        assertFalse(markdown.update(unclosed).single().copyable)
        val finalCode = markdown.update(unclosed, final = true).single()
        assertTrue(finalCode.copyable)
        assertEquals("  echo hi", finalCode.text)
    }

    @Test
    fun finalResultMatchesOneShotAcrossEveryStreamBoundaryAndReplacement() {
        val text = "# Reply\r\n\r\nA **bold** [link](https://example.test).\n- item\n```sh\ntrue\n```\n> end"
        val expected = ChatMarkdown().update(text, final = true)
        for (split in text.indices) {
            val streaming = ChatMarkdown()
            streaming.update(text.take(split))
            assertEquals("Split $split", expected, streaming.update(text, final = true))
        }
        val streaming = ChatMarkdown()
        assertEquals("**start", streaming.update("**start").single().inline.single().text)
        assertTrue(streaming.update("**start**").single().inline.single().bold)
        assertEquals("replacement", streaming.update("replacement", final = true).single().text)
    }

    @Test
    fun pipeTablesParseWithAlignmentInlineCellsAndRaggedRows() {
        val text = "Results:\n| Suite | Before | After |\n|:---|:---:|---:|\n| `tokenizer` | 38 | **42** |\n| a \\| b | 120\n\nAfter the table."
        val blocks = ChatMarkdown().update(text, final = true)
        assertEquals(listOf(MarkdownKind.Paragraph, MarkdownKind.Table, MarkdownKind.Paragraph), blocks.map { it.kind })
        assertEquals("Results:", blocks[0].text)
        val table = blocks[1].table!!
        assertEquals(listOf("Suite", "Before", "After"), table.header.map { cell -> cell.joinToString("") { it.text } })
        assertEquals(listOf(TableAlign.Start, TableAlign.Center, TableAlign.End), table.aligns)
        assertTrue(table.rows[0][0].single().code)
        assertTrue(table.rows[0][2].single().bold)
        // An escaped pipe stays in its cell; a short row is padded to the header's width.
        assertEquals(listOf("a | b", "120", ""), table.rows[1].map { cell -> cell.joinToString("") { it.text } })
        assertEquals("After the table.", blocks[2].text)
    }

    @Test
    fun pipeTextWithoutADelimiterRowAndCodeFencesStayAsTheyWere() {
        val blocks = ChatMarkdown().update("a | b\nc | d\n\n```\n| x |\n|---|\n```", final = true)
        assertEquals(listOf(MarkdownKind.Paragraph, MarkdownKind.Code), blocks.map { it.kind })
        assertEquals("a | b\nc | d", blocks[0].text)
    }

    @Test
    fun aStreamedTableMatchesTheOneShotParseAtEveryBoundary() {
        val text = "Intro\n\n| A | B |\n|---|---|\n| 1 | 2 |\n| 3 | 4 |\n\nDone"
        val expected = ChatMarkdown().update(text, final = true)
        assertEquals(MarkdownKind.Table, expected[1].kind)
        for (split in text.indices) {
            val streaming = ChatMarkdown()
            streaming.update(text.take(split))
            assertEquals("Split $split", expected, streaming.update(text, final = true))
        }
        // While streaming, the open table already shows its rows, including a partial last one.
        val live = ChatMarkdown().update("| A | B |\n|---|---|\n| 1 | 2 |\n| 3")
        assertEquals(2, live.single().table!!.rows.size)
    }

    @Test
    fun aLinkTapAsksFirstUnlessItsSiteIsTrusted() {
        val links = TrustedLinks(InMemoryPreferences())
        val opened = mutableListOf<String>()
        fun tap(markdown: String) {
            val spans = ChatMarkdown().update(markdown, final = true).single().inline
            val annotated = styledSpans(spans, lightColorScheme(), onOpenLink = { url -> links.request(url) { opened += url } })
            val link = annotated.getLinkAnnotations(0, annotated.length).single().item as LinkAnnotation.Url
            link.linkInteractionListener!!.onClick(link)
        }

        // Not trusted: the dialog asks, and nothing opens yet.
        tap("[docs](https://docs.example.test/a)")
        assertTrue("An untrusted link must not open before the user says so", opened.isEmpty())
        assertEquals("https://docs.example.test/a", links.pending.value?.url)
        assertEquals("docs.example.test", links.pending.value?.site)

        // "Always open links to docs.example.test" opens it, and that site's links open at once from then on.
        links.trustPending()
        assertEquals(listOf("https://docs.example.test/a"), opened)
        tap("<https://docs.example.test/b>")
        assertNull(links.pending.value)
        assertEquals(listOf("https://docs.example.test/a", "https://docs.example.test/b"), opened)

        // Another site still asks.
        tap("[home](https://example.test/)")
        assertEquals("https://example.test/", links.pending.value?.url)
        assertEquals(2, opened.size)
    }

    @Test
    fun onlySafeWebLinksReachTheTap() {
        assertEquals("https://example.test/docs", webUrl("https://example.test/docs"))
        assertNull(webUrl("file:///etc/passwd"))
        assertNull(webUrl("javascript:alert(1)"))
        assertNull(webUrl("https://user:pw@example.test/"))
        // An unsafe destination is plain text, not a link.
        val spans = ChatMarkdown().update("[x](file:///etc/passwd) [y](https://user@example.test/)", final = true).single().inline
        assertTrue(spans.all { it.url == null })
    }

    @Test
    fun markdownPreviewLinksAcceptSafeGatewayFilesAndPrefixesAndRejectUnsafeSchemes() {
        assertEquals(MarkdownDestination.PreviewFile("index-v7.19.html"), markdownLinkDestination("index-v7.19.html"))
        assertEquals(MarkdownDestination.PreviewFile("/srv/app/chart.svg"), markdownLinkDestination("/srv/app/chart.svg"))
        assertEquals(MarkdownDestination.PreviewFile("/srv/app/demo 1.html"), markdownLinkDestination("#media:/srv/app/demo%201.html"))
        assertEquals(MarkdownDestination.PreviewAddress("http://localhost:5173/"), markdownLinkDestination("#preview:http%3A%2F%2Flocalhost%3A5173%2F"))
        assertNull(markdownLinkDestination("../etc/passwd"))
        assertNull(markdownLinkDestination("#media:../etc/passwd"))
        assertNull(markdownLinkDestination("#preview:javascript:alert(1)"))
        assertNull(markdownLinkDestination("file:///etc/passwd"))
        assertNull(markdownLinkDestination("#section-heading"))
    }

    @Test
    fun loopbackCheckAndPreviewAddressTrustedLinksGateRejectBypassVectors() {
        listOf("http://localhost:5173/", "http://app.localhost:3000/", "http://127.0.0.1:8080/", "http://127.255.255.254/", "http://[::1]:5173/", "http://0.0.0.0:3000/")
            .forEach { assertTrue("expected loopback: $it", isLoopbackWebUrl(it)) }
        listOf("https://127.evil.com/", "https://127.0.0.1.evil.com/", "https://127.0.0.256/", "https://127.0.0.01/", "https://user@127.0.0.1/", "http://.localhost:3000/")
            .forEach { assertFalse("must NOT treat as loopback: $it", isLoopbackWebUrl(it)) }

        val gw = GatewayConfig("g1", "Remote", "wss://gw.example/api/ws", null, "Ana", true, "remote", null, null, null, null, null, null, "session_token", false, false, null, null)
        fun gate(raw: String): Pair<Boolean, TrustedLinks> {
            val dest = markdownLinkDestination(raw) as MarkdownDestination.PreviewAddress
            val links = TrustedLinks(InMemoryPreferences())
            var opened = false
            val externalUrl = untrustedPreviewWebUrl(resolvePreviewTarget(dest.target, "/srv/app", gw))
            if (externalUrl != null) links.request(externalUrl) { opened = true } else opened = true
            return opened to links
        }

        for ((raw, site) in listOf("#preview:evil.com/phish" to "evil.com", "#preview:https://127.evil.com/" to "127.evil.com", "#preview:http://evil.com/page" to "evil.com")) {
            val (opened, links) = gate(raw)
            assertFalse("must prompt before opening $raw", opened)
            assertEquals(site, links.pending.value?.site)
        }
        val (userOpened, userLinks) = gate("#preview:https://user@evil.com/")
        assertFalse(userOpened)
        assertNull(userLinks.pending.value)
        assertTrue(gate("#preview:http://localhost:5173/").first)
        assertTrue(gate("#preview:/srv/app/index.html").first)
    }
}
