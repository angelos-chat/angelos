import Foundation
import HermesCore

/// The bot editor's capability picks (desktop's create dialog Advanced tabs,
/// `plugins/hermes-bots/create-dialog.tsx:115-160,431-467`, and the edit pane `profile-config.tsx`):
/// a profile's skills, toolsets and MCP servers with what is on, and which sections the user
/// changed. The rules live in the core (`core/src/bots.rs`, `bot_capability_picks_*`).
extension BotCapabilityPicks {
    /// Every row `profiles.describe` lists, as desktop's dialog keeps them (`create-dialog.tsx:446-452`).
    init(_ details: ProfileDetails) {
        self = botCapabilityPicksFromDetails(details: details)
    }

    /// The toolset rows the sheet shows (the Capabilities page's hidden toolsets left out).
    var visibleToolsets: [CapabilityPick] { botCapabilityPicksVisibleToolsets(picks: self) }

    mutating func set(_ kind: BotCapabilityKind, _ name: String, _ enabled: Bool) {
        self = botCapabilityPicksSet(picks: self, kind: kind, name: name, enabled: enabled)
    }

    var isDirty: Bool { botCapabilityPicksIsDirty(picks: self) }

    /// `capabilityPayload` (`create-dialog.tsx:136-160`): only the sections the user changed.
    func applying(to request: ProfileConfigureRequest) -> ProfileConfigureRequest {
        botCapabilityPicksApplying(picks: self, request: request)
    }
}

/// The edit sheet's Skills Hub and MCP setup state (`skills-hub.tsx`, `mcp-setup.tsx`).
struct BotToolsState: Equatable, Sendable {
    var hubQuery = ""
    var hubResults: [SkillHubHit]?
    var hubSearching = false
    var installing: String?
    var installed: Set<String> = []
    var catalog: [McpCatalogEntry] = []
    /// Catalog entry → its setup phase message ("Connected: 3 tools", an error).
    var mcpStatus: [String: String] = [:]
    var mcpBusy: String?
}

extension HermesAppModel {
    /// The picks for a sheet: the bot's own profile when editing, the gateway's `default` when
    /// creating (desktop's `capSource` without a clone, `create-dialog.tsx:423`).
    func loadBotCapabilityPicks(gatewayId: String, profile: String) async -> BotCapabilityPicks? {
        guard let details = try? await client.describeProfile(gatewayId: gatewayId, name: profile) else { return nil }
        return BotCapabilityPicks(details)
    }

    /// Write the changed sections (`profiles.configure`); best-effort on create, as desktop's.
    func saveBotCapabilityPicks(gatewayId: String, profile: String, picks: BotCapabilityPicks) async -> String? {
        guard picks.isDirty else { return nil }
        do {
            let outcome = try await client.configureProfile(gatewayId: gatewayId, name: profile, request: picks.applying(to: ProfileConfigureRequest()))
            let failed = outcome.applied.filter { !$0.value }.map(\.key).sorted()
            return failed.isEmpty ? nil : "Not saved: \(failed.joined(separator: ", "))."
        } catch {
            return error.hermesMessage
        }
    }

    /// `skills.manage search` (`skills-hub.tsx:135-158`): a failure reads as no results, as there.
    func botHubSearch(gatewayId: String, query: String) async -> [SkillHubHit] {
        (try? await client.skillsManageSearch(gatewayId: gatewayId, query: query)) ?? []
    }

    /// `skills.manage install` into the bot's own profile on its own gateway (`skills-hub.tsx:160-198`).
    func botHubInstall(_ bot: RosterBot, name: String) async -> Result<String, Error> {
        do {
            let installed = try await client.skillsManageInstall(gatewayId: bot.gatewayId, profile: bot.name, name: name)
            lastNotice = "Installed \(installed) for \(botDisplayName(bot))."
            return .success(installed)
        } catch {
            return .failure(error)
        }
    }

    /// The bot's MCP catalog (`mcp.catalog` scoped to it).
    func botMcpCatalog(_ bot: RosterBot) async -> [McpCatalogEntry] {
        await loadBotMcpCatalog(bot).value ?? []
    }

    /// The catalog, or why it could not be read: a failed read is not "the gateway offers none".
    func loadBotMcpCatalog(_ bot: RosterBot) async -> LoadState<[McpCatalogEntry]> {
        do {
            return .loaded(try await client.mcpCatalog(gatewayId: bot.gatewayId, profile: bot.name))
        } catch {
            return .failed(error.hermesMessage)
        }
    }

    /// `McpSetupButton` (`mcp-setup.tsx:157-230`): add the catalog entry by its preset when the bot
    /// does not have it yet, store each required key that was filled in (secure values go straight
    /// to the gateway), then test. The answer is what the row shows.
    func setUpBotMcp(_ bot: RosterBot, entry: McpCatalogEntry, keys: [String: String]) async -> (ok: Bool, message: String) {
        await setUpMcpCatalogEntry(gatewayId: bot.gatewayId, profile: bot.name, entry: entry, keys: keys)
    }

    /// The steps of `setUpBotMcp` for any scope (the Capabilities sheet's catalog Add too).
    func setUpMcpCatalogEntry(gatewayId: String, profile: String, entry: McpCatalogEntry, keys: [String: String]) async -> (ok: Bool, message: String) {
        do {
            if !entry.installed {
                _ = try await client.mcpAddServer(gatewayId: gatewayId, profile: profile,
                                                  draft: McpServerDraft(name: entry.name, url: nil, command: nil, args: [], preset: entry.name))
            }
            for key in entry.requires {
                let value = (keys[key] ?? "").trimmingCharacters(in: .whitespacesAndNewlines)
                guard !value.isEmpty else { continue }
                _ = try await client.mcpSetApiKey(gatewayId: gatewayId, profile: profile, name: entry.name, envVar: key, value: value)
            }
            let test = try await client.mcpTestServer(gatewayId: gatewayId, profile: profile, name: entry.name)
            return (test.ok, Self.mcpTestSummary(test))
        } catch {
            return (false, Self.redactedMcpText(error.hermesMessage))
        }
    }
}
