import Observation
import SwiftUI
import UIKit

typealias ChooserPerform = @MainActor (ChooserViewController.Action) -> String?

@MainActor @Observable
final class ChooserState {
    var model = ChooserModel()
    var performAction: ChooserPerform?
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
    @State private var sheet: ChooserSheet.Mode?
    @State private var actionError: String?
    @State private var firstLaunchAddress = ""

    var body: some View {
        NavigationStack {
            ZStack {
                Color(uiColor: .systemGroupedBackground).ignoresSafeArea()
                content.frame(maxWidth: 600)
            }
            .toolbar {
                if state.model.canCancel {
                    ToolbarItem(placement: .cancellationAction) {
                        Button("Cancel") {
                            firstLaunchAddress = ""
                            _ = perform(.cancel)
                        }
                    }
                }
            }
            .sheet(item: $sheet, onDismiss: { actionError = nil }) { mode in
                ChooserSheet(mode: mode, perform: handler)
            }
        }
        .tint(Color(uiColor: ChooserTheme.accent))
        .onChange(of: state.model.status) { _, status in
            switch status {
            case .selection:
                break
            case .connecting(let server):
                announce("Connecting to \(server.displayName)")
            case .failed(let server, let reason):
                announce("Connection to \(server.displayName) failed. \(reason)")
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
        } else if state.model.servers.isEmpty || (state.model.status == .selection && !firstLaunchAddress.isEmpty) {
            FirstLaunchView(address: $firstLaunchAddress, perform: handler)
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
                    Button("Add Server") { sheet = .add }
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
        Button {
            choose(server)
        } label: {
            HStack {
                VStack(alignment: .leading) {
                    Text(server.displayName).foregroundStyle(Color.primary)
                    if connecting(server) {
                        Text("Connecting").font(.subheadline).foregroundStyle(Color.secondary)
                    } else if let reason = failure(server) {
                        Text(reason).font(.subheadline).foregroundStyle(.red)
                    } else {
                        Text(server.url).font(.subheadline).foregroundStyle(Color.secondary)
                    }
                }
                Spacer()
                if connecting(server) {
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
        Button("Edit") { sheet = .edit(server) }
            .tint(.gray)
            .disabled(state.model.status.isConnecting)
    }

    private func choose(_ server: ChooserServer) {
        if failure(server) != nil {
            _ = perform(.retry)
        } else {
            _ = perform(.connect(url: server.url, name: server.name))
        }
    }

    private func connecting(_ server: ChooserServer) -> Bool {
        state.model.status.server?.url == server.url && state.model.status.isConnecting
    }

    private func failure(_ server: ChooserServer) -> String? {
        guard case .failed(let active, let reason) = state.model.status, active.url == server.url else { return nil }
        return reason
    }

    private var handler: ChooserPerform {
        state.performAction ?? { _ in nil }
    }

    private func perform(_ action: ChooserViewController.Action) -> String? {
        let message = handler(action)
        actionError = message
        if let message { announce(message) }
        return message
    }
}

@MainActor
final class ChooserViewController: UIHostingController<ChooserView> {
    enum Action {
        case connect(url: String, name: String)
        case edit(original: String, url: String, name: String)
        case retry, cancel, remove(String)
    }

    var model: ChooserModel {
        get { rootView.state.model }
        set { rootView.state.model = newValue }
    }

    var performAction: ChooserPerform? {
        get { rootView.state.performAction }
        set { rootView.state.performAction = newValue }
    }

    init() {
        super.init(rootView: ChooserView(state: ChooserState()))
    }

    required init?(coder: NSCoder) { return nil }
}
