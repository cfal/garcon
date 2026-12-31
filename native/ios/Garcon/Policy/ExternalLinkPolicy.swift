import Foundation

struct ExternalLinkPolicy: Sendable {
    private static let authSegments: Set<String> = [
        "auth", "oauth", "oauth2", "authorize", "authorization", "login", "signin", "sign-in",
        "callback", "device", "device-code"
    ]
    private static let authKeys: Set<String> = [
        "client_id", "redirect_uri", "redirect_url", "response_type", "code", "state", "token",
        "access_token", "id_token", "device_code", "user_code", "code_challenge", "code_verifier"
    ]

    static func allows(_ target: CanonicalURL, from source: CanonicalURL, deployment: Deployment) -> Bool {
        guard deployment.allows(source), target.origin != deployment.origin,
              !target.path.contains("%"), !target.path.contains("//"),
              target.fragment?.contains("=") != true else { return false }
        if target.hostText.split(separator: ".").contains(where: {
            $0 == "accounts" || authSegments.contains(String($0))
        }) { return false }
        if target.path.split(separator: "/").contains(where: { authSegments.contains($0.lowercased()) }) {
            return false
        }
        for pair in (target.query ?? "").split(separator: "&") {
            let key = String(pair.prefix { $0 != "=" }).replacingOccurrences(of: "+", with: " ")
            guard let decoded = key.removingPercentEncoding, !authKeys.contains(decoded.lowercased()) else {
                return false
            }
        }
        return true
    }
}
