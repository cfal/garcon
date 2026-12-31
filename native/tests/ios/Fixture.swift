import Foundation

let fixtureURL = environmentValue("fixtureURL")
let writtenURL = environmentValue("writtenURL")
let failureURL = environmentValue("failureURL")
let hasScenes = environmentValue("hasScenes") == "true"
let isIPad = environmentValue("isIPad") == "true"
let stalledURL = environmentValue("stalledURL")

private func environmentValue(_ name: String) -> String {
    ProcessInfo.processInfo.environment[name] ?? ""
}
