// Movie Party — Safari containing app.
//
// The app exists so the web extension can be packaged, signed and enabled:
// Safari only loads a web extension from a containing app. It shows the one
// instruction the user needs and nothing else; all companion behaviour lives
// in the extension and the bridge in SafariWebExtensionHandler.swift.

import SwiftUI

@main
struct MoviePartySafariApp: App {
    var body: some Scene {
        WindowGroup {
            MoviePartyInstructionsView()
        }
    }
}

/// Named apart from the converter template's `ContentView` so this file can
/// replace the template's `@main` source in place without a duplicate symbol.
struct MoviePartyInstructionsView: View {
    var body: some View {
        VStack(alignment: .leading, spacing: 16) {
            Text("Movie Party")
                .font(.title.weight(.semibold))
            Text("Turn on the Safari extension to use this browser as a companion:")
                .frame(maxWidth: 420, alignment: .leading)
            VStack(alignment: .leading, spacing: 8) {
                Text("1. Open Safari › Settings › Extensions")
                Text("2. Select “Movie Party Companion”")
                Text("3. Tick the provider sites you want to allow, then Enable")
            }
            .font(.callout.monospacedDigit())
            Text("Then in Movie Party: Settings › Browser setup › Start pairing.")
                .frame(maxWidth: 420, alignment: .leading)
            Text("The extension reports only the tab you pick, and only provider pages. It never reads passwords, cookies or history.")
                .font(.footnote)
                .foregroundStyle(.secondary)
                .frame(maxWidth: 420, alignment: .leading)
        }
        .padding(32)
        .frame(minWidth: 480, minHeight: 260)
    }
}
