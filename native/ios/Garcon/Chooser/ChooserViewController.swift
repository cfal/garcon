import Observation
import SwiftUI
import UIKit

@MainActor @Observable final class ChooserState {
    var model = ChooserModel()
    var performAction: ((ChooserViewController.Action) -> Void)?
}

struct ChooserView: View {
    private enum Field: Hashable { case url, name }
    let state: ChooserState
    @FocusState private var focused: Field?

    var body: some View {
        NavigationStack {
            content
                .navigationTitle("Garcon")
                .toolbar {
                    if state.model.canCancel {
                        ToolbarItem(placement: .cancellationAction) { Button("Cancel") { perform(.cancel) } }
                    }
                    if state.model.status == .selection {
                        ToolbarItem(placement: .topBarTrailing) {
                            Button("Open") { submit() }
                                .fontWeight(.semibold)
                                .disabled(!state.model.canSubmit)
                                .accessibilityLabel("Open server")
                        }
                    }
                }
                .alert(state.model.error ?? "", isPresented: Binding(
                    get: { state.model.error != nil },
                    set: { if !$0 { state.model.error = nil } }
                )) { }
        }
        .tint(Color(uiColor: ChooserTheme.accent))
        .onChange(of: state.model.status) { _, status in
            UIAccessibility.post(notification: .screenChanged, argument: announcement(status))
        }
    }

    @ViewBuilder private var content: some View {
        switch state.model.status {
        case .selection:
            Form {
                if let storageError = state.model.storageError {
                    Section {
                        Text(storageError)
                        Button("Retry") { perform(.retry) }
                    }
                }
                if !state.model.recents.isEmpty {
                    Section("Servers") {
                        ForEach(state.model.recents, id: \.self) { server in
                            Button {
                                focused = nil
                                state.model.enterURL(server)
                            } label: {
                                HStack {
                                    VStack(alignment: .leading) {
                                        Text(state.model.names[server] ?? server).foregroundStyle(Color.primary)
                                        if state.model.names[server] != nil {
                                            Text(server).font(.subheadline).foregroundStyle(Color.secondary)
                                        }
                                    }
                                    Spacer()
                                    if server == serverURL { Image(systemName: "checkmark").accessibilityHidden(true) }
                                }
                            }
                            .accessibilityAddTraits(server == serverURL ? .isSelected : [])
                            .swipeActions { removeButton(server) }
                            .contextMenu { removeButton(server) }
                        }
                        Button("Add Server") {
                            state.model.enterURL("")
                            focused = .url
                        }
                        .disabled(state.model.storageError != nil)
                    }
                }
                Section {
                    LabeledContent("URL") {
                        TextField("Server URL", text: url, prompt: Text("https://garcon.example.com/"))
                            .accessibilityLabel("Server URL")
                            .foregroundStyle(Color.primary)
                            .keyboardType(.URL)
                            .textInputAutocapitalization(.never)
                            .autocorrectionDisabled()
                            .focused($focused, equals: .url)
                    }
                    LabeledContent("Name") {
                        TextField("Name", text: name, prompt: Text("Optional"))
                            .accessibilityLabel("Name (optional)")
                            .foregroundStyle(Color.primary)
                            .focused($focused, equals: .name)
                    }
                } footer: {
                    if state.model.warnHTTP {
                        Text("This endpoint is unencrypted. Use HTTPS, or connect only over a trusted network or VPN.")
                    }
                }
            }
            .submitLabel(.go)
            .onSubmit { submit() }
        case .connecting:
            statusView {
                VStack {
                    ProgressView().accessibilityHidden(true)
                    Text("Connecting")
                }
            }
        case .failed(let reason):
            statusView(reason: reason) { Text("Connection not ready") }
        }
    }

    private func statusView(reason: String? = nil, @ViewBuilder title: () -> some View) -> some View {
        ScrollView {
            ContentUnavailableView {
                title()
            } description: {
                VStack {
                    if let reason { Text(reason) }
                    Text(serverName)
                    Text(serverURL)
                }
            } actions: {
                if reason != nil { Button("Retry") { perform(.retry) }.buttonStyle(.bordered) }
            }
        }
        .defaultScrollAnchor(.center)
        .scrollBounceBehavior(.basedOnSize)
    }

    private func removeButton(_ server: String) -> some View {
        Button("Remove", role: .destructive) { perform(.remove(server)) }
    }

    private func announcement(_ status: ChooserModel.Status) -> String? {
        switch status {
        case .selection: nil
        case .connecting: "Connecting"
        case .failed(let reason): "Connection not ready. \(reason)"
        }
    }

    private var url: Binding<String> {
        Binding(get: { state.model.url }, set: { if $0 != state.model.url { state.model.enterURL($0) } })
    }
    private var name: Binding<String> {
        Binding(get: { state.model.name }, set: { if $0 != state.model.name { state.model.enterName($0) } })
    }
    private var deployment: Deployment? { try? Deployment.parse(state.model.url) }
    private var serverName: String { state.model.name.isEmpty ? (deployment?.url.hostText ?? state.model.url) : state.model.name }
    private var serverURL: String { deployment?.url.text ?? state.model.url }
    private func submit() {
        guard state.model.canSubmit else { return }
        focused = nil
        perform(.submit)
    }

    private func perform(_ action: ChooserViewController.Action) { state.performAction?(action) }
}

@MainActor final class ChooserViewController: UIHostingController<ChooserView> {
    enum Action { case submit, retry, cancel, remove(String) }
    var model: ChooserModel {
        get { rootView.state.model }
        set { rootView.state.model = newValue }
    }
    var performAction: ((Action) -> Void)? {
        get { rootView.state.performAction }
        set { rootView.state.performAction = newValue }
    }

    init() { super.init(rootView: ChooserView(state: ChooserState())) }
    required init?(coder: NSCoder) { return nil }

    override func viewDidLoad() {
        super.viewDidLoad()
        view.accessibilityViewIsModal = true
    }
}
