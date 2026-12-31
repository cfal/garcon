import SwiftUI
import UIKit

struct FirstLaunchView: View {
    @Binding var address: String
    let perform: ChooserPerform
    @State private var error: String?

    var body: some View {
        ScrollView {
            VStack(spacing: 16) {
                ChooserLogo()
                Text("Connect to your Garcon server")
                    .multilineTextAlignment(.center)
                TextField("Server URL", text: $address, prompt: Text("https://garcon.example.com/"))
                    .accessibilityLabel("Server URL")
                    .keyboardType(.URL)
                    .textInputAutocapitalization(.never)
                    .autocorrectionDisabled()
                    .padding(.horizontal)
                    .frame(maxWidth: .infinity, minHeight: 50)
                    .background(
                        Color(uiColor: .secondarySystemGroupedBackground),
                        in: RoundedRectangle(cornerRadius: 12)
                    )
                if chooserHTTP(address) {
                    ChooserWarning()
                }
                if let error {
                    Text(error).foregroundStyle(.red)
                }
                Button {
                    submit()
                } label: {
                    Text("Connect").frame(maxWidth: .infinity)
                }
                .buttonStyle(.borderedProminent)
                .buttonBorderShape(.roundedRectangle(radius: 12))
                .controlSize(.large)
                .foregroundStyle(address.isEmpty ? Color.secondary : Color(uiColor: ChooserTheme.accentText))
                .disabled(address.isEmpty)
            }
            .padding()
        }
        .defaultScrollAnchor(.center)
        .scrollBounceBehavior(.basedOnSize)
        .submitLabel(.go)
        .onSubmit { submit() }
        .onChange(of: address) { _, _ in error = nil }
    }

    private func submit() {
        guard !address.isEmpty else { return }
        if let message = perform(.connect(url: address, name: "")) {
            error = message
            announce(message)
        } else {
            address = ""
        }
    }
}

struct ChooserSheet: View {
    enum Mode: Identifiable {
        case add
        case edit(ChooserServer)

        var id: String {
            switch self {
            case .add:
                return "add"
            case .edit(let server):
                return server.url
            }
        }

        var server: ChooserServer? {
            if case .edit(let server) = self { return server }
            return nil
        }

        var title: String { server == nil ? "Add Server" : "Edit Server" }
    }

    let mode: Mode
    let perform: ChooserPerform
    @Environment(\.dismiss) private var dismiss
    @State private var address: String
    @State private var name: String
    @State private var error: String?

    init(mode: Mode, perform: @escaping ChooserPerform) {
        self.mode = mode
        self.perform = perform
        _address = State(initialValue: mode.server?.url ?? "")
        _name = State(initialValue: mode.server?.name ?? "")
    }

    var body: some View {
        NavigationStack {
            Form {
                Section {
                    LabeledContent {
                        TextField("Server URL", text: $address, prompt: Text("https://garcon.example.com/"))
                            .accessibilityLabel("Server URL")
                            .foregroundStyle(Color.primary)
                            .keyboardType(.URL)
                            .textInputAutocapitalization(.never)
                            .autocorrectionDisabled()
                    } label: {
                        Text("Server URL").accessibilityHidden(true)
                    }
                    LabeledContent {
                        TextField("Name", text: $name, prompt: Text("Optional"))
                            .accessibilityLabel("Name")
                            .foregroundStyle(Color.primary)
                    } label: {
                        Text("Name").accessibilityHidden(true)
                    }
                } footer: {
                    if chooserHTTP(address) {
                        ChooserWarning()
                    }
                    if let error {
                        Text(error).foregroundStyle(.red)
                    }
                }
            }
            .navigationTitle(mode.title)
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel") { dismiss() }
                        .keyboardShortcut(.cancelAction)
                }
                ToolbarItem(placement: .confirmationAction) {
                    Button(mode.server == nil ? "Connect" : "Save") { submit() }
                        .buttonStyle(.borderedProminent)
                        .fontWeight(.semibold)
                        .foregroundStyle(address.isEmpty ? Color.secondary : Color(uiColor: ChooserTheme.accentText))
                        .disabled(address.isEmpty)
                }
            }
            .submitLabel(.go)
            .onSubmit { submit() }
            .onChange(of: address) { _, _ in error = nil }
            .onChange(of: name) { _, _ in error = nil }
        }
    }

    private func submit() {
        guard !address.isEmpty else { return }
        let action: ChooserViewController.Action
        if let server = mode.server {
            action = .edit(original: server.url, url: address, name: name)
        } else {
            action = .connect(url: address, name: name)
        }
        if let message = perform(action) {
            error = message
            announce(message)
        } else {
            dismiss()
        }
    }
}

struct ChooserWarning: View {
    var body: some View {
        Text("This endpoint is unencrypted. Use HTTPS, or connect only over a trusted network or VPN.")
            .foregroundStyle(.red)
    }
}
