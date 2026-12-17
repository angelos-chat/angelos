import HermesCore
import ImageIO
import QuickLook
import SwiftUI

extension EnvironmentValues {
    /// The session the chat shows, for what its messages open (their files).
    @Entry var chatTarget: SessionTarget?
    /// What the chat's messages can do beyond Copy (rule R7); `nil` for a chat not stored yet.
    @Entry var messageActions: MessageActions?
    /// Push another chat over the list (a branch opens one).
    @Entry var showChat: ((HermesAppModel.ChatTab.ID) -> Void)?
}

/// What a message's menu and a reply's actions row can do beyond Copy (rule R7): Rewind and
/// Branch from a stored message, Retry under the newest reply, while the chat is `idle` (no turn,
/// no edit in flight, live history) and `connected`.
struct MessageActions: Equatable {
    let target: SessionTarget
    let idle: Bool
    let connected: Bool
    let rewind: (ChatMessage) -> Void
    let branch: (ChatMessage) -> Void
    /// Sends `/retry`.
    let retry: () -> Void
    let switchModel: () -> Void

    static func == (lhs: Self, rhs: Self) -> Bool {
        lhs.target == rhs.target && lhs.idle == rhs.idle && lhs.connected == rhs.connected
    }
}

private extension MessageFile {
    var galleryPicture: Bool {
        isGatewayPath && kind == .image && classifyFilePreview(path: path) != .webDocument
    }

    func caption(_ bytes: Int?) -> String {
        let type = (name as NSString).pathExtension.uppercased()
        let size = bytes.map { ByteCountFormatter.string(fromByteCount: Int64($0), countStyle: .file) }
        return [type, size].compactMap { $0 }.filter { !$0.isEmpty }.joined(separator: " · ")
    }
}

struct MessageFileList: View {
    let files: [MessageFile]
    var alignment: HorizontalAlignment = .leading

    var body: some View {
        let pictures = files.filter(\.galleryPicture)
        VStack(alignment: alignment, spacing: 6) {
            ForEach(files, id: \.path) { file in
                if !file.galleryPicture || pictures.count < 2 {
                    MessageFileCard(file: file)
                } else if file == pictures.first {
                    MessagePicturePair(pictures: pictures)
                }
            }
        }
    }
}

private struct MessagePicturePair: View {
    let pictures: [MessageFile]
    @State private var sizes: [String: CGSize] = [:]

    private var pair: [MessageFile] { Array(pictures.prefix(2)) }

    private var pairRatio: Double? {
        guard pair.count == 2,
              let first = sizes[pair[0].path], first.width > 0, first.height > 0,
              let second = sizes[pair[1].path], second.width > 0, second.height > 0
        else { return nil }
        return mediaPairRatio(
            firstW: Double(first.width), firstH: Double(first.height),
            secondW: Double(second.width), secondH: Double(second.height)
        )
    }

    var body: some View {
        HStack(alignment: .top, spacing: 6) {
            ForEach(pair, id: \.path) { photo in
                MessageFileCard(file: photo, pictures: pictures, pairRatio: pairRatio) { size in
                    if sizes[photo.path] != size {
                        sizes[photo.path] = size
                    }
                }
                .frame(maxWidth: .infinity)
            }
        }
        .frame(maxWidth: 340)
    }
}

/// One file a message names. An image shows a preview. A tap opens it: images and text in the
/// viewer sheet, a web address in Safari (after the "Open Link?" popup unless its site is
/// trusted), anything else copied from the gateway and shown by Quick Look (which can share it).
/// The menu saves a copy to Files. A file the gateway no longer has says so and cannot be opened
/// or saved. Ported from the Mac's `MessageFileCard`.
struct MessageFileCard: View {
    @Environment(HermesAppModel.self) private var model
    @Environment(\.chatTarget) private var target
    @Environment(\.openURL) private var openURL
    let file: MessageFile
    var pictures: [MessageFile] = []
    var pairRatio: Double? = nil
    var onPixels: ((CGSize) -> Void)? = nil
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @State private var viewing = false
    @State private var pages = 0
    @State private var bytes: Int?
    @State private var pixels = CGSize.zero
    @State private var image: UIImage?
    @State private var opening = false
    @State private var downloading = false
    @State private var gone = false
    @State private var localCopy: URL?

    private var busy: Bool { opening || downloading }
    private var reference: MessageFileReference { file.reference }
    private var isWeb: Bool { reference == .externalUrl }
    private var isUnsafe: Bool { reference == .unsafe }
    private var isGatewayPath: Bool { file.isGatewayPath }
    private var isWebDocument: Bool { isGatewayPath && classifyFilePreview(path: file.path) == .webDocument }
    private var canOpenInPreview: Bool { isGatewayPath && classifyFilePreview(path: file.path) != .sourceOnly }

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            if let image {
                Button(action: open) { picture(image) }
                    .buttonStyle(.plain)
                    .disabled(target == nil || busy || gone)
                    .accessibilityLabel("Open \(file.name)")
            }
            HStack(spacing: 4) {
                Button(action: open) {
                    HStack(spacing: 8) {
                        if image == nil {
                            Image(systemName: isUnsafe ? "exclamationmark.triangle" : (gone ? "questionmark.folder" : symbol))
                                .frame(width: 32, height: 32)
                                .background(AppTheme.surfaceAlt, in: RoundedRectangle(cornerRadius: 8))
                        }
                        Text(file.name).lineLimit(1).truncationMode(.middle)
                        if gone || isUnsafe {
                            Text(isUnsafe ? "Cannot be opened" : "No longer on the server")
                        } else if !file.caption(bytes).isEmpty {
                            Text("· \(file.caption(bytes))").lineLimit(1)
                        }
                        if busy { ProgressView().controlSize(.small) }
                        Spacer(minLength: 0)
                    }
                    .font(image == nil ? AppFont.subheadline : AppFont.caption)
                    .foregroundStyle(AppTheme.muted)
                    .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .disabled(target == nil || busy || gone || isUnsafe)
                .accessibilityLabel("\(kindLabel) \(file.name)")
                if image == nil, pictures.count > 2, pictures[1] == file {
                    Button("+\(pictures.count - 2)") { viewing = true }
                        .accessibilityLabel("Show all pictures")
                }
                Menu {
                    if canOpenInPreview {
                        Button("Open in Preview", systemImage: "globe") {
                            if let target { model.openMessageFileInPreview(target, file) }
                        }
                        .disabled(target == nil || busy || gone)
                    }
                    if isGatewayPath {
                        Button("Save to Files…", systemImage: "square.and.arrow.down", action: download)
                            .disabled(target == nil || busy || gone)
                    }
                    Button(isWeb ? "Copy Address" : "Copy Path", systemImage: "doc.on.doc") {
                        UIPasteboard.general.string = file.path
                    }
                } label: {
                    Image(systemName: "ellipsis")
                        .font(AppFont.symbol(.body))
                        .frame(width: 36, height: 36)
                        .contentShape(Rectangle())
                }
                .foregroundStyle(AppTheme.muted)
                .accessibilityLabel("More for \(file.name)")
            }
        }
        .padding(image == nil ? 6 : 0)
        .frame(maxWidth: 340, alignment: .leading)
        .background(image == nil ? AppTheme.surface : Color.clear, in: RoundedRectangle(cornerRadius: 12))
        .fullScreenCover(isPresented: $viewing) {
            if let target {
                MessageGallery(files: pictures.isEmpty ? [file] : pictures, target: target, start: file)
            }
        }
        .opacity((gone || isUnsafe) ? 0.7 : 1)
        .quickLookPreview($localCopy)
        .onChange(of: localCopy) { old, new in
            // Clean up the temporary preview folder once Quick Look closes (not on view recycle).
            if let old, old != new {
                try? FileManager.default.removeItem(at: old.deletingLastPathComponent())
            }
        }
        .task(id: file.path) {
            // Never auto-fetch external http(s) URLs, unsafe references, or HTML/SVG web documents
            // (D6: removes root-`/` existence and SVG thumbnail probes on card appearance).
            guard let target, isGatewayPath, !isWebDocument else { return }
            if file.galleryPicture, image == nil {
                if let data = await model.messageImage(target, file) {
                    let result = await Task.detached(priority: .userInitiated) {
                        let original = UIImage(data: data)
                        return (decodeMessageImage(data: data, maxWidth: 1020, maxHeight: 1275), original?.size)
                    }.value
                    guard !Task.isCancelled else { return }
                    bytes = data.count
                    pixels = result.1 ?? .zero
                    if pixels.width > 0, pixels.height > 0 {
                        onPixels?(pixels)
                    }
                    image = result.0
                } else {
                    gone = model.isMessageFileKnownGone(target, file)
                }
            } else if file.path.lowercased().hasSuffix(".pdf"), image == nil {
                if let data = await model.messagePDF(target, file) {
                    let cover = await Task.detached(priority: .utility) {
                        (PDFPages.pageCount(data), PDFPages.render(data, maxPages: 1).first)
                    }.value
                    guard !Task.isCancelled else { return }
                    bytes = data.count
                    pages = cover.0
                    image = cover.1.flatMap { UIImage(data: $0) }
                    pixels = image?.size ?? .zero
                } else {
                    gone = model.isMessageFileKnownGone(target, file)
                    bytes = model.messageFileSize(target, file)
                }
            } else if image == nil {
                gone = await model.messageFileIsGone(target, file)
                bytes = model.messageFileSize(target, file)
            }
        }
    }

    private func picture(_ image: UIImage) -> some View {
        let tall = pages == 0 && pixels.width < pixels.height * 0.8
        let slotRatio = pairRatio ?? mediaPreviewRatio(width: Double(pixels.width), height: Double(pixels.height))
        let contain = pages > 0 || mediaPreviewUsesContain(
            width: Double(pixels.width), height: Double(pixels.height), slotRatio: slotRatio
        )
        let shape = RoundedRectangle(cornerRadius: 14, style: .continuous)
        return Color.clear.aspectRatio(CGFloat(slotRatio), contentMode: .fit)
            .overlay {
                GeometryReader { proxy in
                    let width = proxy.size.width
                    let height = proxy.size.height
                    let sx = width / max(1, image.size.width)
                    let sy = height / max(1, image.size.height)
                    let scale = contain ? min(sx, sy) : max(sx, sy)
                    Group {
                        if image.images != nil && !reduceMotion { AnimatedImageView(image: image) }
                        else { Image(uiImage: image.images?.first ?? image).resizable() }
                    }
                    .frame(width: image.size.width * scale, height: image.size.height * scale)
                    .frame(width: width, height: height, alignment: contain ? .center : .top)
                }
            }
            .overlay(alignment: .bottomTrailing) {
                if (tall && pictures.isEmpty) || pages > 0 {
                    LinearGradient(colors: [.clear, .black.opacity(0.45)], startPoint: .top, endPoint: .bottom)
                        .frame(height: 52)
                    Text(pages > 0 ? "\(pages) \(pages == 1 ? "page" : "pages")" : "\(Int(pixels.width)) × \(Int(pixels.height))")
                        .font(AppFont.caption2).foregroundStyle(.white).padding(5)
                        .background(.black.opacity(0.55), in: Capsule()).padding(8)
                }
            }
            .overlay {
                if pictures.count > 2, pictures[1] == file {
                    Color.black.opacity(0.45)
                    Text("+\(pictures.count - 2)").font(AppFont.ui(.title2, .semibold)).foregroundStyle(.white)
                }
            }
            .clipShape(shape)
            .overlay(shape.strokeBorder(AppTheme.border, lineWidth: 1))
            .contentShape(shape)
    }

    private var symbol: String {
        if isWeb { return "link" }
        if isWebDocument { return "globe" }
        switch file.kind {
        case .image: return "photo"
        case .audio: return "waveform"
        case .video: return "film"
        case .document: return file.name.lowercased().hasSuffix(".pdf") ? "doc.richtext" : "doc.text"
        }
    }

    private var kindLabel: String {
        switch file.kind {
        case .image: "Image"
        case .audio: "Audio"
        case .video: "Video"
        case .document: "File"
        }
    }

    private func open() {
        guard let target, !busy, !isUnsafe else { return }
        // A web address opens in Safari only on a tap (never fetched before), and asks first
        // unless its site is trusted.
        if isWeb {
            if let url = HermesAppModel.externalMessageFileURL(file) {
                model.openChatLink(url) { openURL($0) }
            }
            return
        }
        if file.galleryPicture && (image != nil || !pictures.isEmpty) {
            viewing = true
            return
        }
        opening = true
        Task {
            switch await model.openMessageFile(target, file) {
            case .local(let url): localCopy = url
            case .gone: gone = true
            case .shown, .failed: break
            }
            opening = false
        }
    }

    private func download() {
        guard let target, !busy else { return }
        downloading = true
        Task {
            if await model.downloadMessageFile(target, file) { gone = true }
            downloading = false
        }
    }
}

private struct MessageGallery: View {
    @Environment(\.dismiss) private var dismiss
    @Environment(HermesAppModel.self) private var model
    let files: [MessageFile]
    let target: SessionTarget
    @State private var index: Int
    @State private var bytes: Int?
    @State private var shareURL: URL?
    @State private var saving = false

    init(files: [MessageFile], target: SessionTarget, start: MessageFile) {
        self.files = files
        self.target = target
        _index = State(initialValue: files.firstIndex(of: start) ?? 0)
    }

    var body: some View {
        if files.isEmpty {
            Color.black.ignoresSafeArea()
                .onAppear { dismiss() }
        } else {
            let safeIndex = files.indices.contains(index) ? index : 0
            let file = files[safeIndex]
            VStack(spacing: 0) {
                HStack {
                    Button("Close", systemImage: "xmark") { dismiss() }.labelStyle(.iconOnly)
                    VStack(spacing: 3) {
                        Text(file.name).font(AppFont.headline).lineLimit(1).truncationMode(.middle)
                        Text("\(safeIndex + 1) of \(files.count) · \(file.caption(bytes))").font(AppFont.caption)
                    }.frame(maxWidth: .infinity)
                    if let shareURL {
                        ShareLink(item: shareURL).labelStyle(.iconOnly)
                    }
                    Button("Save", systemImage: "square.and.arrow.down") {
                        saving = true
                        Task {
                            _ = await model.downloadMessageFile(target, file)
                            saving = false
                        }
                    }
                    .labelStyle(.iconOnly).disabled(saving)
                }.padding()
                TabView(selection: $index) {
                    ForEach(files.indices, id: \.self) { position in
                        GalleryPage(file: files[position], target: target).tag(position)
                    }
                }.tabViewStyle(.page(indexDisplayMode: .never))
            }
            .background(Color.black.ignoresSafeArea())
            .foregroundStyle(.white).tint(.white)
            .task(id: file.path) {
                clearShare()
                bytes = nil
                guard let data = await model.messageImage(target, file), !Task.isCancelled else { return }
                bytes = data.count
                let folder = FileManager.default.temporaryDirectory.appendingPathComponent("Hermes Files")
                    .appendingPathComponent(UUID().uuidString)
                let url = folder.appendingPathComponent(HermesAppModel.localName(file))
                do {
                    try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
                    try data.write(to: url, options: .atomic)
                    shareURL = url
                } catch {
                    try? FileManager.default.removeItem(at: folder)
                }
            }
            .onDisappear { clearShare() }
        }
    }

    private func clearShare() {
        if let shareURL { try? FileManager.default.removeItem(at: shareURL.deletingLastPathComponent()) }
        shareURL = nil
    }
}

private struct GalleryPage: View {
    @Environment(HermesAppModel.self) private var model
    let file: MessageFile
    let target: SessionTarget
    @State private var image: UIImage?
    @State private var failed = false

    var body: some View {
        Group {
            if let image { ZoomPicture(image: image) }
            else if failed { Text("Picture unavailable") }
            else { ProgressView() }
        }
        .task(id: file.path) {
            guard image == nil else { return }
            if let data = await model.messageImage(target, file) {
                image = UIImage(data: data)
            }
            failed = image == nil
        }
    }
}

private struct ZoomPicture: UIViewRepresentable {
    let image: UIImage

    final class Scroll: UIScrollView, UIScrollViewDelegate {
        let picture = UIImageView()
        private var lastSize = CGSize.zero

        override func layoutSubviews() {
            super.layoutSubviews()
            guard bounds.size != lastSize else { return }
            lastSize = bounds.size
            setZoomScale(1, animated: false)
            picture.frame = CGRect(origin: .zero, size: bounds.size)
            contentSize = bounds.size
        }

        func viewForZooming(in scrollView: UIScrollView) -> UIView? { picture }
    }

    func makeUIView(context: Context) -> Scroll {
        let view = Scroll()
        view.picture.contentMode = .scaleAspectFit
        view.addSubview(view.picture)
        view.maximumZoomScale = 6
        view.delegate = view
        view.contentInsetAdjustmentBehavior = .never
        return view
    }

    func updateUIView(_ view: Scroll, context: Context) { view.picture.image = image }
}

/// A text file or an image read through the gateway (`HermesAppModel.openFile`), with read-only
/// IDE-style viewing and gated plain-text editing (D4, D8).
struct FileViewerSheet: View {
    @Environment(HermesAppModel.self) private var model
    @Environment(\.dismiss) private var dismiss
    let file: OpenFile

    private var live: OpenFile { (model.rail.openFile?.id == file.id ? model.rail.openFile : nil) ?? file }
    private var writeConfirmation: PendingConfirmation? { model.sheetOwnsWriteConfirmation(for: live) ? model.pendingConfirmation : nil }
    private var writeConfirmationShown: Binding<Bool> {
        Binding(get: { writeConfirmation != nil }, set: { if !$0, writeConfirmation != nil { model.pendingConfirmation = nil } })
    }
    private var draftBinding: Binding<String> { Binding(get: { live.draftText }, set: { model.updateOpenFileDraft($0) }) }

    var body: some View {
        NavigationStack {
            content
                .navigationTitle(live.name)
                .navigationBarTitleDisplayMode(.inline)
                .toolbar {
                    if live.isEditing {
                        ToolbarItem(placement: .cancellationAction) { Button("Cancel") { model.cancelEditingOpenFile() }.disabled(live.saving) }
                        ToolbarItem(placement: .confirmationAction) {
                            Button(live.saving ? "Saving…" : "Save") { model.requestSaveOpenFile(content: live.draftText) }
                                .disabled(live.saving || !live.hasUnsavedChanges)
                        }
                    } else {
                        ToolbarItem(placement: .confirmationAction) { Button("Done") { dismiss() } }
                        if live.isEditable {
                            ToolbarItem(placement: .primaryAction) { Button("Edit") { model.beginEditingOpenFile() } }
                        }
                    }
                }
        }
        .interactiveDismissDisabled(live.saving || (live.isEditing && live.hasUnsavedChanges))
        .alert(writeConfirmation?.heading ?? "", isPresented: writeConfirmationShown, presenting: writeConfirmation) { pending in
            Button(pending.confirmLabel, role: pending.isDestructive ? .destructive : nil) { Task { await model.confirm(pending) } }
            Button("Cancel", role: .cancel) {}
        } message: { pending in Text(pending.message) }
    }

    @ViewBuilder
    private var content: some View {
        switch live.content {
        case .loading:
            ProgressView("Reading \(live.name)…")
        case .failed(let message):
            ContentUnavailableView("Could Not Open", systemImage: "exclamationmark.triangle", description: Text(message))
        case .loaded(.image(let image)):
            if let picture = decodeMessageImage(data: image.data, maxWidth: 1600, maxHeight: 1600) {
                ScrollView([.horizontal, .vertical]) {
                    if picture.images != nil {
                        let safeSize = (picture.size.width > 0 && picture.size.height > 0)
                            ? picture.size
                            : CGSize(width: 1, height: 1)
                        AnimatedImageView(image: picture)
                            .aspectRatio(safeSize, contentMode: .fit)
                            .containerRelativeFrame(.horizontal)
                    } else {
                        Image(uiImage: picture)
                            .resizable()
                            .scaledToFit()
                            .containerRelativeFrame(.horizontal)
                    }
                }
                .defaultScrollAnchor(.top)
                .background(Color(uiColor: .systemGroupedBackground))
            } else {
                ContentUnavailableView("Could Not Show the Image", systemImage: "photo")
            }
        case .loaded(.text(let text, let code)):
            if text.binary {
                ContentUnavailableView("Not a Text File", systemImage: "doc", description: Text(live.path))
            } else if live.isEditing {
                VStack(spacing: 0) {
                    if let saveError = live.saveError {
                        HStack(spacing: 8) {
                            Text(saveError).font(AppFont.caption).foregroundStyle(AppTheme.danger).frame(maxWidth: .infinity, alignment: .leading)
                            Button("Reload") { Task { await model.reloadOpenFile() } }
                                .font(AppFont.ui(.caption, .semibold)).disabled(live.saving)
                        }.padding(.horizontal, 12).padding(.vertical, 8).background(AppTheme.surface)
                        Divider()
                    }
                    TextEditor(text: draftBinding)
                        .font(AppFont.mono(.footnote)).textInputAutocapitalization(.never).autocorrectionDisabled()
                        .environment(\.layoutDirection, .leftToRight).disabled(live.saving).padding(.horizontal, 8)
                }
            } else {
                CodeViewerView(
                    documentKey: "file:\(live.id.uuidString):\(live.revision)",
                    mode: .file(text: text, code: code, gutterMarks: live.gutterMarks),
                    onCopyNotice: { model.lastNotice = "Copied." }
                )
            }
        }
    }
}

/// Decodes static images (downsampled via `ImageThumbnailSize`) and multi-frame GIFs via ImageIO.
private func decodeMessageImage(data: Data, maxWidth: Double, maxHeight: Double) -> UIImage? {
    if let source = CGImageSourceCreateWithData(data as CFData, nil) {
        let count = CGImageSourceGetCount(source)
        if count > 1 {
            let limit = min(count, 120)
            let maxPixel = Int(max(maxWidth, maxHeight))
            let options: [CFString: Any] = [
                kCGImageSourceCreateThumbnailFromImageAlways: true,
                kCGImageSourceThumbnailMaxPixelSize: maxPixel,
                kCGImageSourceCreateThumbnailWithTransform: true,
            ]
            var frames: [UIImage] = []
            frames.reserveCapacity(limit)
            var totalDuration: TimeInterval = 0
            for index in 0..<limit {
                guard let cgImage = CGImageSourceCreateThumbnailAtIndex(source, index, options as CFDictionary)
                    ?? CGImageSourceCreateImageAtIndex(source, index, nil)
                else { continue }
                frames.append(UIImage(cgImage: cgImage))
                totalDuration += gifFrameDelay(source: source, index: index)
            }
            if frames.count > 1 {
                return UIImage.animatedImage(with: frames, duration: max(totalDuration, 0.1))
            }
        }
    }
    guard let raw = UIImage(data: data) else { return nil }
    let width = Double(raw.size.width * raw.scale)
    let height = Double(raw.size.height * raw.scale)
    guard let fit = ImageThumbnailSize.aspectFit(
        pixelWidth: width,
        pixelHeight: height,
        maxWidth: maxWidth,
        maxHeight: maxHeight
    ) else { return raw }
    if fit.width >= width && fit.height >= height { return raw }
    return raw.preparingThumbnail(of: CGSize(width: fit.width, height: fit.height)) ?? raw
}

private func gifFrameDelay(source: CGImageSource, index: Int) -> TimeInterval {
    guard let props = CGImageSourceCopyPropertiesAtIndex(source, index, nil) as? [CFString: Any],
          let gif = props[kCGImagePropertyGIFDictionary] as? [CFString: Any]
    else { return 0.1 }
    let raw = (gif[kCGImagePropertyGIFUnclampedDelayTime] as? Double)
        ?? (gif[kCGImagePropertyGIFDelayTime] as? Double)
        ?? 0.1
    return raw < 0.02 ? 0.1 : raw
}

/// UIKit-backed `UIImageView` so multi-frame `UIImage.animatedImage` plays smoothly inside SwiftUI.
private struct AnimatedImageView: UIViewRepresentable {
    let image: UIImage

    func makeUIView(context: Context) -> UIImageView {
        let view = UIImageView()
        view.contentMode = .scaleAspectFit
        view.clipsToBounds = true
        view.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        view.setContentCompressionResistancePriority(.defaultLow, for: .vertical)
        view.setContentHuggingPriority(.defaultLow, for: .horizontal)
        view.setContentHuggingPriority(.defaultLow, for: .vertical)
        return view
    }

    func updateUIView(_ uiView: UIImageView, context: Context) {
        if uiView.image !== image {
            uiView.image = image
        }
        if !uiView.isAnimating {
            uiView.startAnimating()
        }
    }

    static func dismantleUIView(_ uiView: UIImageView, coordinator: ()) {
        uiView.stopAnimating()
        uiView.image = nil
    }
}
