import HermesCore
import SwiftUI

struct GroupRoomDetails: View {
    @Environment(HermesAppModel.self) private var model
    let ref: GroupRoomRef

    var body: some View {
        let screen = model.groupScreen(ref)
        if screen.state != nil {
            GroupRoomDetailsForm(ref: ref, screen: screen)
                .id(ref)
        } else if let error = screen.readError {
            ContentUnavailableView {
                Label("Could Not Load Group", systemImage: "exclamationmark.circle")
            } description: {
                Text(error)
            } actions: {
                Button("Refresh") { Task { await model.readGroupRoom(ref) } }
            }
        } else {
            ProgressView().frame(maxWidth: .infinity, maxHeight: .infinity)
        }
    }
}

private struct GroupRoomDetailsForm: View {
    @Environment(HermesAppModel.self) private var model
    @State private var saved = false
    @State private var saving = false
    let ref: GroupRoomRef
    let screen: GroupRoomScreen

    /// The draft lives in the room's screen, so closing the details keeps unsaved edits.
    private var draft: GroupDetailsDraft { model.groupDetailsDraft(ref) }

    var body: some View {
        Form {
            Section(titled: "Members") {
                ForEach(screen.members, id: \.memberId) { member in
                    memberRow(member)
                }
            }
            Section {
                TextField("Purpose", text: editing(\.purpose), axis: .vertical)
                    .lineLimit(1...4)
                TextField("Shared notes", text: editing(\.notes), axis: .vertical)
                    .lineLimit(3...8)
                Picker("Who answers", selection: editing(\.routing)) {
                    Text("Everyone").tag(GroupRouting.everyone)
                    if screen.driver?.routingModes.contains("auto") == true || draft.routing == .automatic {
                        Text("Auto (the room picks)").tag(GroupRouting.automatic)
                    }
                    ForEach(screen.members, id: \.memberId) { member in
                        Text("Lead · \(HermesAppModel.groupMemberName(member))")
                            .tag(GroupRouting.lead(member.memberId))
                    }
                }
                if let validation { Text(validation).font(AppFont.footnote).foregroundStyle(.red) }
                if let error = screen.error { Text(error).font(AppFont.footnote).foregroundStyle(.red) }
                Button(saving ? "Saving…" : "Save", action: save)
                    .disabled(saving || screen.busy || !model.isConnected(ref.gatewayId)
                              || !model.groupSupports("groups.context", on: ref.gatewayId) || validation != nil)
                if saved { Label("Saved", systemImage: "checkmark").foregroundStyle(.secondary) }
            } header: {
                Text("Room Settings")
                    .font(AppFont.footnote)
            } footer: {
                Text("Scheduled jobs can post here as room:\(ref.roomId).")
                    .textSelection(.enabled)
                    .font(AppFont.footnote)
            }
        }
        .scrollDismissesKeyboard(.interactively)
    }

    private func memberRow(_ member: GroupMember) -> some View {
        let peer = screen.state?.peers.first { $0.memberId == member.memberId }
        let problem = screen.unjoined[member.memberId]
        let lead = screen.state?.context?.leadMemberId == member.memberId
        return VStack(alignment: .leading, spacing: 4) {
            Text(HermesAppModel.groupMemberName(member))
                .font(AppFont.ui(.body, .medium))
            Text("@\(member.handle)" + (lead ? " · Lead" : "") + (member.peer == nil ? "" : " · Another gateway"))
                .font(AppFont.caption)
                .foregroundStyle(.secondary)
            if member.peer != nil {
                let status = peer?.status ?? "missing"
                Text(GroupPhoneRules.peerStatus(status))
                    .font(AppFont.footnote)
                    .foregroundStyle(status == "ready" ? Color.secondary : Color.orange)
                if status != "ready" {
                    if let problem { Text(problem).font(AppFont.footnote).foregroundStyle(.secondary) }
                    let joining = screen.rejoining.contains(member.memberId)
                    Button(joining ? "Joining…" : "Retry Join") {
                        Task { await model.rejoinGroupPeer(member.memberId) }
                    }
                    .disabled(joining || !model.isConnected(ref.gatewayId))
                }
            }
        }
    }

    private func editing<Value>(_ keyPath: WritableKeyPath<GroupDetailsDraft, Value>) -> Binding<Value> {
        Binding(get: { model.groupDetailsDraft(ref)[keyPath: keyPath] }, set: { value in
            saved = false
            model.editGroupDetails(ref) { $0[keyPath: keyPath] = value }
        })
    }

    private var validation: String? {
        GroupPhoneRules.contextError(purpose: draft.purpose, notes: draft.notes, routing: draft.routing, members: screen.members)
    }

    private func save() {
        let draft = draft
        saving = true
        Task {
            let ok = await model.saveGroupContext(purpose: draft.purpose, notes: draft.notes,
                                                  routing: draft.routing.method, leadMemberId: draft.routing.leadMemberId)
            let now = model.groupDetailsDraft(ref)
            if now.purpose == draft.purpose, now.notes == draft.notes, now.routing == draft.routing { saved = ok }
            saving = false
        }
    }
}
