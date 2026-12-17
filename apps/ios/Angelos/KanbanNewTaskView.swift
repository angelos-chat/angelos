import HermesCore
import SwiftUI

/// New-task sheet (D2, D5): title, description, board assignee picker, tenant with suggestions,
/// integer priority stepper, optional single parent, and "Start in triage" toggle.
struct KanbanNewTaskView: View {
    @Environment(HermesAppModel.self) private var model
    let scene: KanbanSceneState

    var body: some View {
        NavigationStack {
            Group {
                if let form = scene.newTaskForm {
                    formBody(form)
                } else {
                    EmptyView()
                }
            }
            .navigationTitle("New task")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel") { scene.dismissNewTask() }
                        .disabled(scene.newTaskForm?.submitting == true)
                }
                ToolbarItem(placement: .confirmationAction) {
                    let form = scene.newTaskForm
                    Button(form?.submitting == true ? "Creating…" : "Create") {
                        _ = scene.submitNewTask(using: model)
                    }
                    .disabled(form?.canSubmit != true)
                }
            }
        }
        .interactiveDismissDisabled(scene.newTaskForm?.submitting == true)
    }

    private func formBody(_ form: KanbanNewTaskForm) -> some View {
        let assignees = KanbanRules.reassignOptions(boardAssignees: form.assignees, current: form.assignee)
        let parents = parentOptions(for: form)
        return Form {
            Section {
                TextField("Title", text: binding(\.title, fallback: form.title))
                    .disabled(form.submitting)
                TextField("Description", text: binding(\.body, fallback: form.body), axis: .vertical)
                    .lineLimit(3...6)
                    .disabled(form.submitting)
            }
            Section {
                Picker("Assignee", selection: binding(\.assignee, fallback: form.assignee)) {
                    Text("Unassigned").tag(nil as String?)
                    ForEach(assignees, id: \.self) { name in
                        Text(name).tag(name as String?)
                    }
                }
                .disabled(form.submitting)
                HStack(spacing: 8) {
                    TextField("Tenant", text: binding(\.tenant, fallback: form.tenant))
                        .disabled(form.submitting)
                    if !form.tenants.isEmpty {
                        Menu {
                            ForEach(form.tenants, id: \.self) { tenant in
                                Button(tenant) { scene.updateNewTask { $0.tenant = tenant } }
                            }
                        } label: {
                            Image(systemName: "chevron.down.circle")
                                .foregroundStyle(.secondary)
                        }
                        .accessibilityLabel("Tenant suggestions")
                        .disabled(form.submitting)
                    }
                }
                Stepper("Priority: \(form.priority)", value: binding(\.priority, fallback: form.priority))
                    .disabled(form.submitting)
                Picker("Depends on (parent)", selection: parentSelection(parents: parents, fallback: form.parentId)) {
                    Text("None").tag(nil as String?)
                    ForEach(parents) { candidate in
                        Text(KanbanRules.linkedTitle(candidate)).tag(candidate.id as String?)
                    }
                }
                .disabled(form.submitting)
                Toggle("Start in triage", isOn: binding(\.triage, fallback: form.triage))
                    .disabled(form.submitting)
            }
            if let error = form.error {
                Section {
                    Text(error).font(AppFont.caption).foregroundStyle(AppTheme.danger)
                }
            }
        }
        .scrollDismissesKeyboard(.interactively)
    }

    private func parentOptions(for form: KanbanNewTaskForm) -> [KanbanLinkedTask] {
        guard let pid = form.parentId, !form.parentCandidates.contains(where: { $0.id == pid }) else {
            return form.parentCandidates
        }
        return [KanbanLinkedTask(id: pid, title: form.parentTitle ?? pid, status: nil)] + form.parentCandidates
    }

    private func parentSelection(parents: [KanbanLinkedTask], fallback: String?) -> Binding<String?> {
        Binding(
            get: { scene.newTaskForm.map(\.parentId) ?? fallback },
            set: { next in
                let title = next.flatMap { id in parents.first(where: { $0.id == id }).map(KanbanRules.linkedTitle) ?? id }
                scene.updateNewTask { $0.parentId = next; $0.parentTitle = title }
            }
        )
    }

    private func binding<T>(_ path: WritableKeyPath<KanbanNewTaskForm, T>, fallback: T) -> Binding<T> {
        Binding(
            get: { scene.newTaskForm.map { $0[keyPath: path] } ?? fallback },
            set: { value in scene.updateNewTask { $0[keyPath: path] = value } }
        )
    }
}
