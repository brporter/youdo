import SwiftUI
import XCTest

final class AccentTests: XCTestCase {
    func testActionContrast() throws {
        let accent = try XCTUnwrap(UIColor(named: "ActionTint"))
        let minimumTextContrast = 4.5

        for style in [UIUserInterfaceStyle.light, .dark] {
            let traits = UITraitCollection(userInterfaceStyle: style)
            let foreground = luminance(accent.resolvedColor(with: traits))

            for background in [UIColor.systemBackground, .secondarySystemBackground, .tertiarySystemBackground] {
                let surface = luminance(background.resolvedColor(with: traits))
                let ratio = (max(foreground, surface) + 0.05) / (min(foreground, surface) + 0.05)
                XCTAssertGreaterThanOrEqual(ratio, minimumTextContrast, "\(style) on \(background)")
            }
        }
    }

    // WCAG relative luminance uses linear sRGB components.
    private func luminance(_ color: UIColor) -> Double {
        let rgb = Color(uiColor: color).resolve(in: EnvironmentValues())
        return 0.2126 * Double(rgb.linearRed) + 0.7152 * Double(rgb.linearGreen) + 0.0722 * Double(rgb.linearBlue)
    }
}
