import Foundation
import Testing
@testable import RemoteStarterKit

/// `crates/relay-server/tests/fixtures/live_activity.json`: every state the relay pushes to the run on the Lock Screen.
/// iOS decodes a push with a plain `JSONDecoder` and says nothing when that fails, so a mismatch would only show as an
/// activity that never changes. The relay's tests check what it sends against the same file.
struct LiveActivityFixtureTests {
    private struct Case: Decodable {
        struct Expected: Decodable {
            var phase: String
            var end_reason: String?
            var ends_at_unix: Double?
            var total_duration_s: Double
            var coolant_c: Int?
            var start_coolant_c: Int?
        }

        var name: String
        var content_state: RunActivityState
        var expected: Expected
    }

    @Test func thePhoneReadsWhatTheRelaySends() throws {
        let url = URL(filePath: #filePath).appending(path: "../../../../../../crates/relay-server/tests/fixtures/live_activity.json").standardized
        let cases = try JSONDecoder().decode([Case].self, from: Data(contentsOf: url))
        var reasons: Set<RunEndReason> = []
        for item in cases {
            let state = item.content_state, expected = item.expected
            switch state.phase {
            case .starting: #expect(expected.phase == "starting")
            case .running: #expect(expected.phase == "running")
            case .ended(let reason):
                #expect(expected.phase == "ended")
                #expect(reason.rawValue == expected.end_reason, "\(item.name)")
                reasons.insert(reason)
            }
            #expect(state.endsAt?.timeIntervalSince1970 == expected.ends_at_unix, "\(item.name)")
            #expect(state.totalDuration == expected.total_duration_s, "\(item.name)")
            #expect(state.coolantC == expected.coolant_c, "\(item.name)")
            #expect(state.startCoolantC == expected.start_coolant_c, "\(item.name)")
            #expect(state.stopStatus == .none && state.extendStatus == .none, "\(item.name)")
        }
        #expect(reasons == Set(RunEndReason.allCases))
    }
}
