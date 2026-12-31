import Observation
import SwiftUI
import UIKit

typealias ChooserPerform = @MainActor (ChooserState.Action) -> String?

@MainActor @Observable
final class ChooserState {
    enum Action {
        case connect(url: String, name: String)
        case edit(original: String, url: String, name: String)
        case retry, cancel, remove(String)
    }

    var model = ChooserModel()
    var performAction: ChooserPerform?
    var firstLaunchHasDraft = false
    var firstLaunchDismissal = 0
}

@MainActor
func announce(_ text: String) {
    UIAccessibility.post(notification: .announcement, argument: text)
}

struct ChooserLogo: View {
    var body: some View {
        Image("Logo")
            .resizable()
            .scaledToFit()
            .frame(height: 64)
            .frame(maxWidth: .infinity)
            .padding(.vertical, 8)
            .accessibilityLabel("Garcon")
            .accessibilityAddTraits(.isHeader)
    }
}

struct ChooserView: View {
    let state: ChooserState
    @State private var sheet: ChooserServer?
    @State private var actionError: String?

    var body: some View {
        NavigationStack {
            ZStack {
                Color(uiColor: .systemGroupedBackground).ignoresSafeArea()
                content.frame(maxWidth: 600)
            }
            .toolbar {
                if state.model.canCancel {
                    ToolbarItem(placement: .cancellationAction) {
                        Button("Cancel") { _ = perform(.cancel) }
                    }
                }
            }
            .sheet(item: $sheet, onDismiss: { actionError = nil }) { server in
                ChooserSheet(server: server, perform: handler)
            }
        }
        .tint(Color(uiColor: ChooserTheme.accent))
        .onChange(of: state.model.status) { _, status in
            switch status {
            case .selection:
                break
            case .connecting(let target):
                announce("Connecting to \(displayName(for: target))")
            case .failed(let target, let reason):
                announce("Connection to \(displayName(for: target)) failed. \(reason)")
            }
        }
    }

    @ViewBuilder
    private var content: some View {
        if let storageError = state.model.storageError {
            Form {
                Section {
                    Text(storageError)
                    Button("Retry") { _ = perform(.retry) }
                }
            }
        } else if state.model.servers.isEmpty || (state.model.status == .selection && state.firstLaunchHasDraft) {
            FirstLaunchView(perform: handler) {
                state.firstLaunchHasDraft = $0
            }
            .id(state.firstLaunchDismissal)
        } else {
            List {
                Section {
                    ChooserLogo()
                        .listRowBackground(Color.clear)
                }
                Section {
                    ForEach(state.model.servers) { server in
                        row(server)
                    }
                    Button("Add Server") { sheet = ChooserServer(url: "", name: "") }
                        .disabled(state.model.status.isConnecting)
                    if let actionError {
                        Text(actionError).foregroundStyle(.red)
                    }
                }
            }
            .listStyle(.insetGrouped)
        }
    }

    private func row(_ server: ChooserServer) -> some View {
        let status = state.model.status(for: server)
        return Button {
            choose(server)
        } label: {
            HStack {
                VStack(alignment: .leading) {
                    Text(server.displayName).foregroundStyle(Color.primary)
                    if case .connecting = status {
                        Text("Connecting").font(.subheadline).foregroundStyle(Color.secondary)
                    } else if case .failed(_, let reason) = status {
                        Text(reason).font(.subheadline).foregroundStyle(.red)
                    } else {
                        Text(server.url).font(.subheadline).foregroundStyle(Color.secondary)
                    }
                }
                Spacer()
                if status.isConnecting {
                    ProgressView()
                        .controlSize(.small)
                        .accessibilityHidden(true)
                }
                if server.insecure {
                    Image(systemName: "lock.open")
                        .foregroundStyle(Color.secondary)
                        .accessibilityLabel("Unencrypted HTTP server")
                }
                if server.url == state.model.openURL {
                    Image(systemName: "checkmark").accessibilityHidden(true)
                }
            }
        }
        .disabled(state.model.status.isConnecting)
        .accessibilityAddTraits(server.url == state.model.openURL ? .isSelected : [])
        .swipeActions(allowsFullSwipe: false) { editButtons(server) }
        .contextMenu { editButtons(server) }
    }

    @ViewBuilder
    private func editButtons(_ server: ChooserServer) -> some View {
        Button("Remove", role: .destructive) { _ = perform(.remove(server.url)) }
            .tint(.red)
            .disabled(state.model.status.isConnecting)
        Button("Edit") { sheet = server }
            .tint(.gray)
            .disabled(state.model.status.isConnecting)
    }

    private func choose(_ server: ChooserServer) {
        if case .failed = state.model.status(for: server) {
            _ = perform(.retry)
        } else {
            _ = perform(.connect(url: server.url, name: server.name))
        }
    }

    private var handler: ChooserPerform {
        state.performAction ?? { _ in nil }
    }

    private func displayName(for target: RestoredScene) -> String {
        let url = target.deployment.url.text
        return state.model.servers.first { $0.url == url }?.displayName ?? target.deployment.url.hostText
    }

    private func perform(_ action: ChooserState.Action) -> String? {
        let message = handler(action)
        actionError = message
        if let message { announce(message) }
        return message
    }
}
