import Testing

@testable import Rohditor

struct LicensesTests {
  @Test func coverTheAppAndItsLibraries() throws {
    let licenses = try Licenses.load()
    #expect(licenses.first?.libraries == ["Rohditor"])
    #expect(licenses.contains { $0.libraries.contains("uniffi") })
    #expect(licenses.allSatisfy { !$0.text.isEmpty })
    #expect(Set(licenses.map(\.id)).count == licenses.count)
  }
}
