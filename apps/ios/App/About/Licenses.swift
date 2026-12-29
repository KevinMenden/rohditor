import Foundation

/// The license of one or more libraries in the app.
nonisolated struct License: Identifiable, Hashable {
  let libraries: [String]
  let text: String

  /// Two licenses can be for libraries of the same name.
  var id: Self { self }
  var title: String { libraries.joined(separator: ", ") }
}

/// The licenses of the app and of what is in it. `scripts/phone-app-licenses.sh` writes the files.
nonisolated enum Licenses {
  static func load(from bundle: Bundle = .main) throws -> [License] {
    func file(_ name: String) throws -> Data {
      guard let folder = bundle.url(forResource: "Licenses", withExtension: nil) else {
        throw CocoaError(.fileNoSuchFile)
      }
      return try Data(contentsOf: folder.appending(path: name))
    }
    func license(_ libraries: [String], _ name: String) throws -> License {
      License(libraries: libraries, text: String(decoding: try file(name), as: UTF8.self))
    }
    struct Crates: Decodable {
      let packages: [String]
      let text: String
    }

    let crates = try JSONDecoder().decode([Crates].self, from: file("rust_crates.json"))
    return [
      try license(["Rohditor"], "mpl-2.0.txt"),
      try license(["Rust standard library"], "apache-2.0.txt"),
      try license(["Zstandard"], "zstandard.txt"),
    ] + crates.map { License(libraries: $0.packages, text: $0.text) }
  }
}
