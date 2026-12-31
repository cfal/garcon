import SwiftUI
import UIKit

struct FirstLaunchView: View {
    let perform: ChooserPerform
    @State private var address = ""
    @State private var error: String?

    var body: some View {
        ScrollView {
            VStack(spacing: 16) {
                ChooserLogo()
                Text("Connect to your Garcon server")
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
                Button(action: submit) {
                    Text("Connect").frame(maxWidth: .infinity)
                }
                .buttonStyle(.borderedProminent)
                .controlSize(.large)
                .frame(maxWidth: .infinity, minHeight: 50)
                .foregroundStyle(Color(uiColor: ChooserTheme.accentText))
                .disabled(address.isEmpty)
            }
            .padding()
        }
        .defaultScrollAnchor(.center)
        .scrollBounceBehavior(.basedOnSize)
        .submitLabel(.go)
        .onSubmit(submit)
        .onChange(of: address) { _, _ in error = nil }
    }

    private func submit() {
        guard !address.isEmpty else { return }
        if case .failure(let message) = perform(.connect(url: address, name: "")) {
            error = message
            announceError(message)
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
                    LabeledContent("Address") {
                        TextField("Server URL", text: $address, prompt: Text("https://garcon.example.com/"))
                            .accessibilityLabel("Server URL")
                            .foregroundStyle(Color.primary)
                            .keyboardType(.URL)
                            .textInputAutocapitalization(.never)
                            .autocorrectionDisabled()
                    }
                    LabeledContent("Name (optional)") {
                        TextField("Name (optional)", text: $name, prompt: Text("Optional"))
                            .accessibilityLabel("Name (optional)")
                            .foregroundStyle(Color.primary)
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
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel") { dismiss() }
                        .keyboardShortcut(.cancelAction)
                }
                ToolbarItem(placement: .confirmationAction) {
                    Button(mode.server == nil ? "Connect" : "Save", action: submit)
                        .disabled(address.isEmpty)
                }
            }
            .submitLabel(.go)
            .onSubmit(submit)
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
        switch perform(action) {
        case .success:
            dismiss()
        case .failure(let message):
            error = message
            announceError(message)
        }
    }
}

struct ChooserWarning: View {
    var body: some View {
        Text("This endpoint is unencrypted. Use HTTPS, or connect only over a trusted network or VPN.")
            .foregroundStyle(.red)
    }
}

private func announceError(_ message: String) {
    UIAccessibility.post(notification: .announcement, argument: message)
}
