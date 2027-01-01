import Foundation

let fixtureURL = environmentValue("fixtureURL")
let requestsURL = environmentValue("requestsURL")
let writtenURL = environmentValue("writtenURL")
let failureURL = environmentValue("failureURL")
let hasScenes = environmentValue("hasScenes") == "true"
let isIPad = environmentValue("isIPad") == "true"
let stalledURL = environmentValue("stalledURL")

private func environmentValue(_ name: String) -> String {
    guard let value = ProcessInfo.processInfo.environment[name] else {
        fatalError("Missing test environment value: \(name)")
    }
    return value
}
