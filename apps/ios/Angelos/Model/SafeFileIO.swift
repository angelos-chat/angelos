import Foundation

/// Single-component filename sanitization for temp exports, Quick Look previews, and downloads:
/// strips control characters and Unicode BiDi overrides, flattens path separators, rejects `.`/`..`,
/// and clamps UTF-8 length to 255 bytes while preserving short extensions.
enum SafeFileName {
    static let maxUtf8Bytes = 255

    static func sanitize(_ raw: String, fallback: String = "file") -> String {
        var cleaned = String()
        cleaned.unicodeScalars.reserveCapacity(raw.unicodeScalars.count)
        for scalar in raw.unicodeScalars {
            let v = scalar.value
            // Strip ASCII/C1 control characters (including NUL, CR, LF) and Unicode BiDi controls.
            if v < 0x20 || (v >= 0x7F && v <= 0x9F) { continue }
            if v == 0x061C || v == 0x200E || v == 0x200F
                || (v >= 0x202A && v <= 0x202E)
                || (v >= 0x2066 && v <= 0x2069) {
                continue
            }
            if scalar == "/" || scalar == "\\" || scalar == ":" {
                cleaned.unicodeScalars.append("_")
            } else {
                cleaned.unicodeScalars.append(scalar)
            }
        }
        let trimmed = cleaned.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty, trimmed != ".", trimmed != ".." else { return fallback }
        let clamped = clampUtf8(trimmed, limit: maxUtf8Bytes)
        guard !clamped.isEmpty, clamped != ".", clamped != ".." else { return fallback }
        return clamped
    }

    private static func clampUtf8(_ name: String, limit: Int) -> String {
        guard name.utf8.count > limit else { return name }
        if let dot = name.lastIndex(of: "."), dot != name.startIndex {
            let ext = String(name[dot...])
            if ext.utf8.count <= 32, ext.utf8.count < limit {
                let stemBudget = limit - ext.utf8.count
                let stem = prefixUtf8(String(name[..<dot]), maxBytes: stemBudget)
                if !stem.isEmpty { return stem + ext }
            }
        }
        return prefixUtf8(name, maxBytes: limit)
    }

    private static func prefixUtf8(_ string: String, maxBytes: Int) -> String {
        var out = ""
        var used = 0
        for scalar in string.unicodeScalars {
            let len = scalar.utf8.count
            if used + len > maxBytes { break }
            out.unicodeScalars.append(scalar)
            used += len
        }
        return out
    }
}

/// Reads a local file without loading unbounded gigabytes into RAM first.
/// Safe to call from `Task.detached` off `@MainActor`.
enum BoundedFileReader {
    enum ReadError: LocalizedError, Equatable {
        case tooLarge(name: String, limitBytes: Int)

        var errorDescription: String? {
            switch self {
            case .tooLarge(let name, let limitBytes):
                let limit = ByteCountFormatter.string(fromByteCount: Int64(limitBytes), countStyle: .file)
                return "\(name) exceeds the \(limit) limit."
            }
        }
    }

    /// Maximum size accepted for an imported SSH private key (OpenSSH / PEM).
    static let maxSshKeyBytes = 128 * 1024

    struct BatchResult: Sendable {
        var files: [(name: String, data: Data)]
        var errors: [String]
    }

    static func read(url: URL, maxBytes: Int) throws -> Data {
        let name = url.lastPathComponent.isEmpty ? "File" : url.lastPathComponent
        if let size = fileSize(of: url), size > maxBytes {
            throw ReadError.tooLarge(name: name, limitBytes: maxBytes)
        }
        let handle = try FileHandle(forReadingFrom: url)
        defer { try? handle.close() }
        let data = try handle.read(upToCount: maxBytes + 1) ?? Data()
        if data.count > maxBytes {
            throw ReadError.tooLarge(name: name, limitBytes: maxBytes)
        }
        return data
    }

    /// Reads picked URLs off `@MainActor`, stating each file's size first and enforcing both
    /// per-file (`maxFileBytes`) and aggregate (`maxTotalBytes - existingTotalBytes`) budgets
    /// BEFORE reading bytes into memory.
    static func readBatch(
        urls: [URL],
        maxFileBytes: Int,
        maxTotalBytes: Int,
        existingTotalBytes: Int = 0,
        maxCount: Int? = nil,
        securityScoped: Bool = true,
        readFile: (URL, Int) throws -> Data = BoundedFileReader.read
    ) -> BatchResult {
        var files: [(name: String, data: Data)] = []
        var errors: [String] = []
        let limitedUrls: ArraySlice<URL>
        if let maxCount, urls.count > maxCount {
            errors.append("Only the first \(maxCount) selected files were attached.")
            limitedUrls = urls.prefix(maxCount)
        } else {
            limitedUrls = urls[...]
        }
        var remaining = max(0, maxTotalBytes - existingTotalBytes)
        let totalLimitLabel = ByteCountFormatter.string(fromByteCount: Int64(maxTotalBytes), countStyle: .file)

        for url in limitedUrls {
            #if canImport(Darwin)
            let scoped = securityScoped && url.startAccessingSecurityScopedResource()
            defer { if scoped { url.stopAccessingSecurityScopedResource() } }
            #else
            _ = securityScoped
            #endif
            let name = url.lastPathComponent.isEmpty ? "File" : url.lastPathComponent

            // Stat size first so oversized files or aggregate overflows are refused before reading.
            if let size = fileSize(of: url) {
                if size > maxFileBytes {
                    errors.append(ReadError.tooLarge(name: name, limitBytes: maxFileBytes).localizedDescription)
                    continue
                }
                if size > remaining {
                    errors.append("\(name) was skipped: attachments are limited to \(totalLimitLabel) total.")
                    continue
                }
            } else if remaining == 0 {
                errors.append("\(name) was skipped: attachments are limited to \(totalLimitLabel) total.")
                continue
            }

            // Also cap the read itself in case the file grows after stat or omits `fileSizeKey`.
            let budget = min(maxFileBytes, remaining)
            do {
                let data = try readFile(url, budget)
                remaining = max(0, remaining - data.count)
                files.append((name: name, data: data))
            } catch ReadError.tooLarge {
                if budget < maxFileBytes {
                    errors.append("\(name) was skipped: attachments are limited to \(totalLimitLabel) total.")
                } else {
                    errors.append(ReadError.tooLarge(name: name, limitBytes: maxFileBytes).localizedDescription)
                }
            } catch {
                errors.append("\(name) could not be read: \(error.localizedDescription)")
            }
        }
        return BatchResult(files: files, errors: errors)
    }

    static func fileSize(of url: URL) -> Int? {
        if let size = try? url.resourceValues(forKeys: [.fileSizeKey]).fileSize {
            return size
        }
        if let attrs = try? FileManager.default.attributesOfItem(atPath: url.path),
           let number = attrs[.size] as? NSNumber {
            return number.intValue
        }
        return nil
    }
}

/// Aspect-fit thumbnail size helper that preserves aspect ratio and never upscales small images.
enum ImageThumbnailSize {
    static func aspectFit(
        pixelWidth: Double,
        pixelHeight: Double,
        maxWidth: Double,
        maxHeight: Double
    ) -> (width: Double, height: Double)? {
        guard pixelWidth > 0, pixelHeight > 0, maxWidth > 0, maxHeight > 0 else { return nil }
        let scale = min(1.0, min(maxWidth / pixelWidth, maxHeight / pixelHeight))
        return (
            width: max(1.0, (pixelWidth * scale).rounded()),
            height: max(1.0, (pixelHeight * scale).rounded())
        )
    }
}
