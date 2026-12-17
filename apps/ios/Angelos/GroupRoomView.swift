import HermesCore
import SwiftUI
import UIKit

struct GroupRoomView: View {
    @Environment(HermesAppModel.self) private var model
    @Environment(ShownChats.self) private var navigation
    @State private var renaming = false
    @State private var name = ""
    @State private var disbanding = false
    /// The wide iPad pane's discard question (no sheet is up then, so the parent can alert).
    @State private var discardQuestion = false
    /// The details sheet's own discard question: an alert on the parent cannot present over it.
    @State private var sheetDiscardQuestion = false
    let ref: GroupRoomRef

    var body: some View {
        let screen = model.groupScreen(ref)
        GeometryReader { geometry in
            let wide = UIDevice.current.userInterfaceIdiom == .pad && geometry.size.width >= 720
            HStack(spacing: 0) {
                conversation(screen)
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
                if wide, screen.detailsOpen {
                    Divider()
                    GroupRoomDetails(ref: ref)
                        .frame(width: 310)
                        .disabled(model.groups.open != ref)
                }
            }
            .sheet(isPresented: detailsSheet(wide: wide)) {
                NavigationStack {
                    GroupRoomDetails(ref: ref)
                        .disabled(model.groups.open != ref)
                        .navigationTitle("Group Details")
                        .navigationBarTitleDisplayMode(.inline)
                        .interactiveDismissDisabled(model.groupDetailsEdited(ref))
                        .alert("Discard Changes?", isPresented: $sheetDiscardQuestion) {
                            Button("Discard", role: .destructive, action: discardChanges)
                            Button("Keep Editing", role: .cancel) {}
                        } message: {
                            Text("The room details have unsaved changes.")
                        }
                        .toolbar {
                            ToolbarItem(placement: .confirmationAction) {
                                Button("Done") {
                                    if model.groupDetailsEdited(ref) { sheetDiscardQuestion = true } else { model.setGroupDetails(false, for: ref) }
                                }
                            }
                        }
                }
            }
        }
        .navigationTitle(model.groupName(ref))
        .navigationBarTitleDisplayMode(.inline)
        .toolbar(.hidden, for: .tabBar)
        .toolbar {
            ToolbarItemGroup(placement: .primaryAction) {
                if screen.working || screen.busy || screen.stopping {
                    Button(screen.stopping ? "Stopping…" : "Stop", systemImage: "stop.circle") {
                        Task { await model.stopGroup() }
                    }
                    .tint(.red)
                    .disabled(screen.stopping || screen.driver == nil || !model.isConnected(ref.gatewayId) || model.groups.open != ref)
                }
                Button("Group Details", systemImage: "info.circle") {
                    if screen.detailsOpen { closeDetails() } else { model.setGroupDetails(true, for: ref) }
                }
                Menu {
                    Button("Rename…", systemImage: "pencil") {
                        name = model.groupName(ref)
                        renaming = true
                    }
                    .disabled(screen.busy || !model.isConnected(ref.gatewayId) || model.groups.open != ref)
                    Button("Refresh", systemImage: "arrow.clockwise") {
                        Task { await model.readGroupRoom(ref) }
                    }
                    Button("Disband…", systemImage: "trash", role: .destructive) { disbanding = true }
                        .disabled(screen.busy || screen.stopping || !model.isConnected(ref.gatewayId))
                } label: {
                    Label("Group Actions", systemImage: "ellipsis")
                }
            }
        }
        .alert("Rename Group Chat", isPresented: $renaming) {
            TextField("Name", text: $name)
            Button("Rename") {
                let entered = name.trimmingCharacters(in: .whitespacesAndNewlines)
                Task { await model.renameGroup(entered) }
            }
            .disabled(name.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
            Button("Cancel", role: .cancel) {}
        }
        .modifier(GroupDisbandQuestion(ref: ref, presented: $disbanding) {
            navigation.remove(.groupRoom(ref))
        })
        .alert("Discard Changes?", isPresented: $discardQuestion) {
            Button("Discard", role: .destructive, action: discardChanges)
            Button("Keep Editing", role: .cancel) {}
        } message: {
            Text("The room details have unsaved changes.")
        }
        .task(id: ref) { await model.openGroupRoom(ref) }
        .onChange(of: model.gateway(ref.gatewayId) == nil, initial: true) { _, removed in
            if removed { navigation.remove(.groupRoom(ref)) }
        }
        .onDisappear { model.closeGroupRoom(ref) }
    }

    /// The pane's info toggle (no sheet is up on a wide iPad): unsaved edits ask before they are
    /// dropped. The draft itself stays in the room's screen, so a rotation or leaving the room
    /// keeps it without asking.
    private func closeDetails() {
        if model.groupDetailsEdited(ref) { discardQuestion = true } else { model.setGroupDetails(false, for: ref) }
    }

    private func discardChanges() {
        model.discardGroupDetails(ref)
        model.setGroupDetails(false, for: ref)
    }

    private func detailsSheet(wide: Bool) -> Binding<Bool> {
        Binding(get: { !wide && model.groupScreen(ref).detailsOpen }, set: {
            if !wide { model.setGroupDetails($0, for: ref) }
        })
    }

    private func conversation(_ screen: GroupRoomScreen) -> some View {
        GroupTimelineView(ref: ref, screen: screen)
            .safeAreaInset(edge: .bottom, spacing: 0) {
                GroupComposerView(ref: ref, screen: screen)
            }
            .disabled(model.groups.open != ref)
    }
}
