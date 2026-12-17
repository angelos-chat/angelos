import Foundation
import HermesCore
import XCTest
@testable import Angelos

final class CodeViewerModelTests: XCTestCase {

    // MARK: - Highlighting & language detection

    func testHighlightOffMainDetectsLanguagesAndPreservesPlainOverflow() async {
        let rust = await CodeDocument.highlightOffMain(text: "fn main() {\n    let x = 42;\n}\n", path: "/srv/app/main.rs", gatewayLanguage: "text")
        XCTAssertEqual(rust.language, .rust)
        XCTAssertEqual(rust.languageLabel, "Rust")
        XCTAssertEqual(rust.lineCount, 4, "trailing newline produces final empty line")
        XCTAssertEqual(rust.lines[0].spans.first?.kind, .keyword)
        XCTAssertEqual(rust.lines[3].text, "")

        let html = await CodeDocument.highlightOffMain(text: "<script>const n = 7;</script>", path: "/srv/app/index.html", gatewayLanguage: nil)
        XCTAssertEqual(html.language, .html)
        XCTAssertEqual(html.languageLabel, "HTML")
        XCTAssertFalse(html.lines[0].spans.isEmpty)

        let unknown = await CodeDocument.highlightOffMain(text: "hello\r\nworld", path: "/srv/app/notes.unknown", gatewayLanguage: nil)
        XCTAssertNil(unknown.language)
        XCTAssertEqual(unknown.languageLabel, "Plain text")
        XCTAssertEqual(unknown.lines.map(\.text), ["hello", "world"])

        let empty = await CodeDocument.highlightOffMain(text: "", path: "/srv/app/empty.txt", gatewayLanguage: nil)
        XCTAssertEqual(empty.lineCount, 1)
        XCTAssertEqual(empty.lines[0].text, "")

        // Lines past C1's 5,000-line highlight cap remain delivered and plain.
        let manyLines = Array(repeating: "let a = 1;", count: 5_005).joined(separator: "\n")
        let big = await CodeDocument.highlightOffMain(text: manyLines, path: "/srv/app/big.rs", gatewayLanguage: "rust")
        XCTAssertEqual(big.lineCount, 5_005)
        XCTAssertEqual(big.lines[5_004].text, "let a = 1;")
    }

    // MARK: - Find, wrap, Go to line

    func testFindSupportsCaseSensitivityWrapAroundAndCapLabel() {
        var viewer = CodeViewerModel()
        XCTAssertFalse(viewer.wrap, "wrap starts off by default")
        viewer.toggleWrap()
        XCTAssertTrue(viewer.wrap)

        let text = "Foo foo\nbar FOO\nbaz"
        viewer.syncDocument(key: "doc-1", lineCount: 3, isDiffMode: false)

        viewer.runFind(in: text, query: "foo", caseSensitive: false)
        XCTAssertEqual(viewer.matches.count, 3)
        XCTAssertEqual(viewer.findCountLabel, "1/3")
        XCTAssertEqual(viewer.activeMatch, CodeMatch(line: 0, start: 0, end: 3))
        XCTAssertEqual(viewer.matches(onLine: 0).count, 2)
        XCTAssertEqual(viewer.matches(onLine: 1).count, 1)

        XCTAssertEqual(viewer.nextMatch(), CodeMatch(line: 0, start: 4, end: 7))
        XCTAssertEqual(viewer.findCountLabel, "2/3")
        XCTAssertEqual(viewer.nextMatch(), CodeMatch(line: 1, start: 4, end: 7))
        XCTAssertEqual(viewer.findCountLabel, "3/3")
        XCTAssertEqual(viewer.nextMatch(), CodeMatch(line: 0, start: 0, end: 3), "wraps to first")
        XCTAssertEqual(viewer.previousMatch(), CodeMatch(line: 1, start: 4, end: 7), "wraps to last")

        viewer.runFind(in: text, query: "FOO", caseSensitive: true)
        XCTAssertEqual(viewer.matches.count, 1)
        XCTAssertEqual(viewer.findCountLabel, "1/1")

        viewer.runFind(in: text, query: "a\nb", caseSensitive: false)
        XCTAssertTrue(viewer.matches.isEmpty)
        XCTAssertEqual(viewer.findCountLabel, "0/0")

        viewer.runFind(in: text, query: "", caseSensitive: false)
        XCTAssertEqual(viewer.findCountLabel, "")

        // 10,000+ match cap label.
        let cappedText = String(repeating: "a", count: 10_050)
        viewer.runFind(in: cappedText, query: "a", caseSensitive: true)
        XCTAssertTrue(viewer.isFindCapped)
        XCTAssertEqual(viewer.findCountLabel, "1/10,000+")
    }

    func testGoToLineValidatesInFilesAndIsUnavailableInDiffs() {
        var viewer = CodeViewerModel()
        viewer.syncDocument(key: "f1", lineCount: 10, isDiffMode: false)
        viewer.openGoToLine()
        XCTAssertTrue(viewer.isGoToLineOpen)

        XCTAssertEqual(viewer.submitGoToLine("0"), .error("Enter a line between 1 and 10."))
        XCTAssertNotNil(viewer.goToError)
        XCTAssertNil(viewer.highlightedLine)

        XCTAssertEqual(viewer.submitGoToLine("-3"), .error("Enter a line between 1 and 10."))
        XCTAssertEqual(viewer.submitGoToLine("11"), .error("Enter a line between 1 and 10."))
        XCTAssertEqual(viewer.submitGoToLine("abc"), .error("Enter a line between 1 and 10."))

        XCTAssertEqual(viewer.submitGoToLine(" 7 "), .jumped(6))
        XCTAssertNil(viewer.goToError)
        XCTAssertEqual(viewer.highlightedLine, 6)
        XCTAssertFalse(viewer.isGoToLineOpen)

        // Diff mode hides Go to line while keeping Find + Wrap.
        viewer.syncDocument(key: "d1", lineCount: 5, isDiffMode: true)
        viewer.openGoToLine()
        XCTAssertFalse(viewer.isGoToLineOpen)
        if case .error = viewer.submitGoToLine("2") {} else { XCTFail("diff mode must reject go to line") }

        let diff = parseUnifiedDiff(diff: "@@ -1,2 +1,2 @@\n-old alpha\n+new alpha\n keep\n")
        let rows = DiffLine.fileDiffRows(diff)
        viewer.syncDocument(key: "d2", lineCount: rows.count, isDiffMode: true)
        viewer.runFind(in: CodeViewerModel.searchableText(forDiffRows: rows), query: "alpha", caseSensitive: false)
        XCTAssertEqual(viewer.matches.map(\.line), [1, 2])
    }

    // MARK: - Gutter mapping & stale-revision drops

    func testGutterMappingClampsOutOfRangeMarksAndDropsStaleRevisions() {
        var viewer = CodeViewerModel()
        viewer.syncDocument(key: "f1:0", lineCount: 3, isDiffMode: false)
        let rev1 = viewer.documentRevision

        let marks = [
            DiffGutterMark(line: 0, kind: .added),
            DiffGutterMark(line: 1, kind: .modified),
            DiffGutterMark(line: 2, kind: .deleted),
            DiffGutterMark(line: 99, kind: .added),
        ]
        XCTAssertTrue(viewer.applyGutterMarks(marks, forRevision: rev1))
        XCTAssertEqual(viewer.gutterByLine, [0: .added, 1: .modified, 2: .deleted])

        // Start a Find search, then switch document before results arrive.
        let findToken = viewer.beginFind(query: "fn", caseSensitive: false)
        viewer.syncDocument(key: "f1:1", lineCount: 4, isDiffMode: false)
        XCTAssertNotEqual(viewer.documentRevision, rev1)
        XCTAssertTrue(viewer.gutterByLine.isEmpty)

        // Late gutter and Find results for the previous revision are dropped.
        XCTAssertFalse(viewer.applyGutterMarks(marks, forRevision: rev1))
        XCTAssertTrue(viewer.gutterByLine.isEmpty)
        XCTAssertFalse(viewer.applyFindMatches([CodeMatch(line: 0, start: 0, end: 2)],
                                               forDocumentRevision: findToken.docRev, findRevision: findToken.findRev))
        XCTAssertTrue(viewer.matches.isEmpty)

        // Newer search revision supersedes earlier search on the same document.
        let oldSearch = viewer.beginFind(query: "a", caseSensitive: false)
        let newSearch = viewer.beginFind(query: "ab", caseSensitive: false)
        XCTAssertFalse(viewer.applyFindMatches([CodeMatch(line: 0, start: 0, end: 1)],
                                               forDocumentRevision: oldSearch.docRev, findRevision: oldSearch.findRev))
        XCTAssertTrue(viewer.applyFindMatches([CodeMatch(line: 0, start: 0, end: 2)],
                                              forDocumentRevision: newSearch.docRev, findRevision: newSearch.findRev))
        XCTAssertEqual(viewer.matches.count, 1)
    }

    // MARK: - Display cap & UTF-16 emoji slicing

    func testDisplayCapKeepsEmojiIntactAndStyledRunsOverlayMatches() {
        // Emoji ("😀" = 2 UTF-16 units) before a keyword and Find match.
        let line = "😀 fn foo() { foo }"
        let spans = [
            CodeSpan(start: 0, end: 3, kind: .plain),
            CodeSpan(start: 3, end: 5, kind: .keyword),
            CodeSpan(start: 5, end: UInt32(line.utf16.count), kind: .plain),
        ]
        let matches = findInCode(text: line, query: "foo", caseSensitive: true)
        XCTAssertEqual(matches.count, 2)
        let runs = CodeViewerModel.styledRuns(lineText: line, spans: spans, matches: matches, activeMatch: matches[1])
        XCTAssertEqual(runs.map(\.text).joined(), line)
        XCTAssertTrue(runs.contains(StyledCodeRun(text: "fn", kind: .keyword, match: .none)))
        XCTAssertTrue(runs.contains(StyledCodeRun(text: "foo", kind: .plain, match: .match)))
        XCTAssertTrue(runs.contains(StyledCodeRun(text: "foo", kind: .plain, match: .active)))

        // Display cap truncates drawn line cleanly without splitting a surrogate pair; Find still searches full text.
        let longLine = String(repeating: "😀", count: 6_000) + "needle"
        XCTAssertEqual(findInCode(text: longLine, query: "needle", caseSensitive: true).count, 1)
        let cappedRuns = CodeViewerModel.styledRuns(
            lineText: longLine, spans: [], matches: findInCode(text: longLine, query: "needle", caseSensitive: true),
            maxUTF16: 11
        )
        XCTAssertEqual(cappedRuns.first?.text, String(repeating: "😀", count: 5), "cut before split surrogate (10 UTF-16 units)")
        XCTAssertEqual(cappedRuns.last?.isTruncationTail, true)
        XCTAssertEqual(cappedRuns.last?.text, " … 6001 more chars")

        XCTAssertEqual(CodeViewerModel.formatLineNumber(0, digits: 3), "  1")
        XCTAssertEqual(CodeViewerModel.formatLineNumber(99, digits: 3), "100")
    }

    // MARK: - Workspace integration (gutter, Preview Source, Edit confirmation & failed save)

    @MainActor
    private func makeModel() async throws -> (HermesAppModel, FakeGatewayClient, SessionRef, SessionTarget, () -> Void) {
        let configDir = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        let suite = "hermes-codeviewer-\(UUID().uuidString)"
        let defaults = UserDefaults(suiteName: suite)!
        let fake = FakeGatewayClient()
        let model = HermesAppModel(manager: try MultiGatewayManager(configDir: configDir.path), client: fake, defaults: defaults)
        fake.putInProject(["s1"], gatewayId: "g1")
        let gw = GatewayConfig(
            id: "g1", name: "G1", endpoint: "wss://gw.example/api/ws", authToken: nil, operatorName: "ops",
            isActive: false, mode: "remote", sshHost: nil, sshUser: nil, sshPort: nil, sshKeyPath: nil,
            sshRemotePort: nil, credentialKind: "session_token"
        )
        try model.addGateway(gw)
        await waitUntil { model.isConnected("g1") }
        let ref = SessionRef(gatewayId: "g1", sessionId: "s1")
        model.openSession(gatewayId: "g1", sessionId: "s1", profile: "default", title: "S1")
        await waitUntil { model.sessions[ref]?.historyLoaded == true }
        var info = SessionInfoUpdate.empty
        info.cwd = "/srv/app"
        model.apply(.session(ref, .info(info: info)))
        let t = SessionTarget(ref: ref, profile: "default", title: "S1")
        let cleanup = {
            model.shutdown()
            defaults.removePersistentDomain(forName: suite)
            try? FileManager.default.removeItem(at: configDir)
        }
        return (model, fake, ref, t, cleanup)
    }

    @MainActor
    func testOpenFileLoadsGutterSilentlyFallsBackToStagedAndDropsStaleRevision() async throws {
        let (model, fake, _, t, cleanup) = try await makeModel()
        defer { cleanup() }

        fake.gitRoot = "/srv/app"
        fake.textFiles["/srv/app/pkg/main.rs"] = "fn main() {\n    println!(\"hi\");\n}\n"
        fake.diffs["pkg/main.rs"] = """
        diff --git a/pkg/main.rs b/pkg/main.rs
        --- a/pkg/main.rs
        +++ b/pkg/main.rs
        @@ -1,2 +1,3 @@
         fn main() {
        +    println!("hi");
         }
        """
        await model.openFile(t, path: "/srv/app/pkg/main.rs", root: "/srv/app/pkg")
        await waitUntil { model.rail.openFile?.gutterMarks.isEmpty == false }
        XCTAssertEqual(model.rail.openFile?.gutterMarks, [DiffGutterMark(line: 1, kind: .added)])
        XCTAssertNil(model.lastError)

        // Staged-only fallback when working-tree diff is empty.
        fake.diffs["pkg/main.rs"] = nil
        fake.stagedDiffs["pkg/main.rs"] = """
        diff --git a/pkg/main.rs b/pkg/main.rs
        --- a/pkg/main.rs
        +++ b/pkg/main.rs
        @@ -1,3 +1,3 @@
         fn main() {
        -    println!("old");
        +    println!("hi");
         }
        """
        await model.reloadOpenFile()
        await waitUntil { model.rail.openFile?.gutterMarks == [DiffGutterMark(line: 1, kind: .modified)] }
        XCTAssertEqual(model.rail.openFile?.revision, 1)

        // Silent failure when git fails.
        fake.fail["gitReviewDiff"] = .Unavailable(message: "git unavailable")
        await model.reloadOpenFile()
        try? await Task.sleep(for: .milliseconds(40))
        XCTAssertEqual(model.rail.openFile?.gutterMarks, [])
        XCTAssertNil(model.lastError)

        // Stale gutter response dropped when file reloads before delayed diff returns.
        fake.fail["gitReviewDiff"] = nil
        fake.diffDelay = .milliseconds(80)
        await model.reloadOpenFile()
        let staleRev = model.rail.openFile?.revision ?? 0
        fake.diffDelay = nil
        fake.stagedDiffs["pkg/main.rs"] = nil
        await model.reloadOpenFile()
        XCTAssertEqual(model.rail.openFile?.revision, staleRev + 1)
        try? await Task.sleep(for: .milliseconds(120))
        XCTAssertEqual(model.rail.openFile?.gutterMarks, [], "delayed gutter from previous revision was dropped")

        // Message file with root "/" never fetches git gutter.
        fake.textFiles["/tmp/msg.txt"] = "hello"
        let gitCallsBefore = fake.calls("fsGitRoot").count
        await model.openFile(t, path: "/tmp/msg.txt", root: "/")
        try? await Task.sleep(for: .milliseconds(30))
        XCTAssertEqual(fake.calls("fsGitRoot").count, gitCallsBefore)
    }

    @MainActor
    func testSheetOwnsWriteConfirmationAndFailedWriteKeepsDraft() async throws {
        let (model, fake, _, t, cleanup) = try await makeModel()
        defer { cleanup() }

        fake.textFiles["/srv/app/a.rs"] = "fn a() {}\n"
        await model.openFile(t, path: "/srv/app/a.rs", root: "/srv/app")
        let open = try XCTUnwrap(model.rail.openFile)
        XCTAssertFalse(model.sheetOwnsWriteConfirmation(for: open))

        model.beginEditingOpenFile()
        model.updateOpenFileDraft("fn b() {}\n")
        XCTAssertEqual(model.rail.openFile?.draftText, "fn b() {}\n")
        XCTAssertEqual(model.rail.openFile?.hasUnsavedChanges, true)

        model.requestSaveOpenFile(content: "fn b() {}\n")
        let pending = try XCTUnwrap(model.pendingConfirmation)
        XCTAssertTrue(model.sheetOwnsWriteConfirmation(for: try XCTUnwrap(model.rail.openFile)))

        // A gateway refusal (`ok == false`) keeps edit mode and preserves the user's draft.
        fake.writeOk = false
        await model.confirm(pending)
        XCTAssertEqual(model.rail.openFile?.isEditing, true)
        XCTAssertEqual(model.rail.openFile?.draftText, "fn b() {}\n")
        XCTAssertNotNil(model.rail.openFile?.saveError)
        XCTAssertNil(model.lastNotice)

        // Retrying once writable succeeds, bumps revision, and re-highlights.
        fake.writeOk = true
        model.requestSaveOpenFile(content: "fn b() {}\n")
        await model.confirm(try XCTUnwrap(model.pendingConfirmation))
        XCTAssertEqual(model.rail.openFile?.isEditing, false)
        XCTAssertEqual(model.rail.openFile?.loadedText, "fn b() {}\n")
        XCTAssertEqual(model.rail.openFile?.revision, 1)
        if case .loaded(.text(_, let code))? = model.rail.openFile?.content {
            XCTAssertEqual(code.language, .rust)
            XCTAssertEqual(code.lines[0].text, "fn b() {}")
        } else {
            XCTFail("expected highlighted Rust document after save")
        }
    }

    @MainActor
    func testTruncatedFileAndPreviewSourcePreserveLanguageWithoutPreviewGutter() async throws {
        let (model, fake, ref, t, cleanup) = try await makeModel()
        defer { cleanup() }

        fake.textFiles["/srv/app/big.rs"] = "fn big() {}"
        fake.truncatedFiles.insert("/srv/app/big.rs")
        await model.openFile(t, path: "/srv/app/big.rs", root: "/srv/app")
        XCTAssertEqual(model.rail.openFile?.isEditable, false)
        if case .loaded(.text(let file, let code))? = model.rail.openFile?.content {
            XCTAssertTrue(file.truncated)
            XCTAssertEqual(code.language, .rust)
            XCTAssertEqual(code.languageLabel, "Rust")
        } else {
            XCTFail("expected truncated Rust document")
        }

        // Preview Source loads highlighted HTML and never requests git gutter (D7).
        model.closeOpenFile()
        try? await Task.sleep(for: .milliseconds(20))
        fake.gitRoot = "/srv/app"
        fake.textFiles["/srv/app/index.html"] = "<h1>Hi</h1>"
        fake.truncatedFiles.insert("/srv/app/index.html")
        fake.diffs["index.html"] = "diff --git a/index.html b/index.html\n@@ -1 +1 @@\n-old\n+<h1>Hi</h1>\n"
        let gitBefore = fake.calls("fsGitRoot").count
        let diffBefore = fake.calls("gitReviewDiff").count
        model.openPreview(ref, source: "/srv/app/index.html", label: "Index", reveal: true, provenance: .file)
        let tab = try XCTUnwrap(model.rail.previews[ref]?.selected)
        model.setPreviewMode(ref, id: tab.id, mode: .source)
        await waitUntil {
            if case .loaded(.text)? = model.rail.previews[ref]?.files[tab.id]?.content { return true }
            return false
        }
        try? await Task.sleep(for: .milliseconds(20))
        if case .loaded(.text(let file, let code))? = model.rail.previews[ref]?.files[tab.id]?.content {
            XCTAssertTrue(file.truncated)
            XCTAssertEqual(code.language, .html)
            XCTAssertEqual(code.languageLabel, "HTML")
        } else {
            XCTFail("expected highlighted Preview Source")
        }
        XCTAssertEqual(model.rail.previews[ref]?.files[tab.id]?.gutterMarks, [])
        XCTAssertEqual(fake.calls("fsGitRoot").count, gitBefore, "Preview Source must not discover git root")
        XCTAssertEqual(fake.calls("gitReviewDiff").count, diffBefore, "Preview Source must not fetch diff gutter")
    }

    func testHorizontalScrollAnchorAndGoToLineClosesFind() {
        XCTAssertEqual(CodeViewerModel.horizontalScrollAnchor(matchStart: 0, lineUTF16Length: 100), 0, accuracy: 1e-9)
        XCTAssertEqual(CodeViewerModel.horizontalScrollAnchor(matchStart: 50, lineUTF16Length: 100), 0.5, accuracy: 1e-9)
        XCTAssertEqual(CodeViewerModel.horizontalScrollAnchor(matchStart: 120, lineUTF16Length: 100), 1, accuracy: 1e-9)
        XCTAssertEqual(CodeViewerModel.horizontalScrollAnchor(matchStart: 0, lineUTF16Length: 0), 0, accuracy: 1e-9)
        XCTAssertEqual(CodeViewerModel.horizontalScrollAnchor(matchStart: 5_000, lineUTF16Length: 20_000), 0.5, accuracy: 1e-9)

        var viewer = CodeViewerModel()
        viewer.syncDocument(key: "f1", lineCount: 5, isDiffMode: false)
        viewer.openFind()
        viewer.runFind(in: "alpha\nbeta alpha", query: "alpha", caseSensitive: false)
        XCTAssertEqual(viewer.matches.count, 2)
        let pending = viewer.beginFind(query: "beta", caseSensitive: false)

        viewer.openGoToLine()
        XCTAssertTrue(viewer.isGoToLineOpen)
        XCTAssertFalse(viewer.isFindOpen)
        XCTAssertEqual(viewer.findQuery, "")
        XCTAssertTrue(viewer.matches.isEmpty)
        XCTAssertNil(viewer.activeMatch)
        XCTAssertFalse(viewer.applyFindMatches([CodeMatch(line: 1, start: 0, end: 4)],
                                               forDocumentRevision: pending.docRev, findRevision: pending.findRev))
    }

    func testCodeDocumentCachesEditabilityAndLossyUtf8() async {
        let plain = FsTextFile(path: "/a.rs", text: "fn a() {}", language: "rust", mimeType: "text/plain",
                               byteSize: 9, truncated: false, binary: false)
        let plainDoc = await CodeDocument.highlightOffMain(file: plain, path: plain.path)
        XCTAssertTrue(plainDoc.isEditable)
        XCTAssertFalse(plainDoc.isLossyUtf8)

        let truncated = FsTextFile(path: "/b.rs", text: "fn b()", language: "rust", mimeType: "text/plain",
                                   byteSize: 999, truncated: true, binary: false)
        let truncatedDoc = await CodeDocument.highlightOffMain(file: truncated, path: truncated.path)
        XCTAssertFalse(truncatedDoc.isEditable)
        XCTAssertFalse(truncatedDoc.isLossyUtf8)

        let lossy = FsTextFile(path: "/c.txt", text: "ok\u{FFFD}", language: "text", mimeType: "text/plain",
                               byteSize: 3, truncated: false, binary: false)
        let lossyDoc = await CodeDocument.highlightOffMain(file: lossy, path: lossy.path)
        XCTAssertFalse(lossyDoc.isEditable)
        XCTAssertTrue(lossyDoc.isLossyUtf8)
    }

    @MainActor
    func testFailedReloadPreservesContentEditModeAndDraft() async throws {
        let (model, fake, _, t, cleanup) = try await makeModel()
        defer { cleanup() }

        fake.textFiles["/srv/app/a.rs"] = "fn a() {}\n"
        await model.openFile(t, path: "/srv/app/a.rs", root: "/srv/app")
        model.beginEditingOpenFile()
        model.updateOpenFileDraft("fn draft() {}\n")

        fake.fail["fsReadText"] = .Connection(message: "offline")
        await model.reloadOpenFile()
        XCTAssertEqual(model.rail.openFile?.loadedText, "fn a() {}\n")
        XCTAssertEqual(model.rail.openFile?.isEditing, true)
        XCTAssertEqual(model.rail.openFile?.draftText, "fn draft() {}\n")
        XCTAssertEqual(model.rail.openFile?.saveError?.contains("offline"), true)
    }

    @MainActor
    func testReloadDropsResultIfSaveStartsInFlight() async throws {
        let (model, fake, _, t, cleanup) = try await makeModel()
        defer { cleanup() }

        fake.textFiles["/srv/app/a.rs"] = "fn a() {}\n"
        await model.openFile(t, path: "/srv/app/a.rs", root: "/srv/app")
        model.beginEditingOpenFile()
        model.updateOpenFileDraft("fn draft() {}\n")

        fake.textFiles["/srv/app/a.rs"] = "fn remote() {}\n"
        fake.readTextDelay = .milliseconds(100)
        let reload = Task { await model.reloadOpenFile() }
        await waitUntil { fake.calls("fsReadText").count >= 2 }
        model.rail.openFile?.saving = true
        await reload.value

        XCTAssertEqual(model.rail.openFile?.revision, 0)
        XCTAssertEqual(model.rail.openFile?.loadedText, "fn a() {}\n")
        XCTAssertEqual(model.rail.openFile?.isEditing, true)
        XCTAssertEqual(model.rail.openFile?.draftText, "fn draft() {}\n")
    }

    @MainActor
    func testOpenFileRefusesReplacingUnsavedEditOrActiveSave() async throws {
        let (model, fake, _, t, cleanup) = try await makeModel()
        defer { cleanup() }

        fake.textFiles["/srv/app/a.rs"] = "fn a() {}\n"
        fake.textFiles["/srv/app/b.rs"] = "fn b() {}\n"
        await model.openFile(t, path: "/srv/app/a.rs", root: "/srv/app")
        let originalId = model.rail.openFile?.id

        model.beginEditingOpenFile()
        model.updateOpenFileDraft("fn edited() {}\n")
        await model.openFile(t, path: "/srv/app/b.rs", root: "/srv/app")
        XCTAssertEqual(model.rail.openFile?.id, originalId)
        XCTAssertEqual(model.rail.openFile?.draftText, "fn edited() {}\n")
        XCTAssertEqual(model.lastNotice, "Finish or discard the edit in the other window first.")

        model.cancelEditingOpenFile()
        model.rail.openFile?.saving = true
        model.lastNotice = nil
        await model.openFile(t, path: "/srv/app/b.rs", root: "/srv/app")
        XCTAssertEqual(model.rail.openFile?.id, originalId)
        XCTAssertEqual(model.lastNotice, "Finish or discard the edit in the other window first.")

        model.rail.openFile?.saving = false
        await model.openFile(t, path: "/srv/app/b.rs", root: "/srv/app")
        XCTAssertEqual(model.rail.openFile?.path, "/srv/app/b.rs")
    }

    @MainActor
    private func waitUntil(timeout: Duration = .seconds(2), _ condition: () -> Bool) async {
        let deadline = ContinuousClock.now + timeout
        while !condition() && ContinuousClock.now < deadline {
            try? await Task.sleep(for: .milliseconds(10))
        }
    }
}
