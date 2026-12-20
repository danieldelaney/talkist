import AppKit
import SwiftUI

struct SettingsView: View {
    @ObservedObject var controller: AppController

    var body: some View {
        VStack(spacing: 10) {
            if !controller.isFullyReady {
                if !controller.modelReady {
                    ModelSetupRow(controller: controller)
                }
                PermissionRow(
                    title: "Accessibility",
                    subtitle: "Hotkey & pasting",
                    granted: controller.accessibilityGranted,
                    buttonTitle: UserDefaults.standard.bool(forKey: "askedAccessibility") ? "Open Settings" : "Allow",
                    action: controller.requestAccessibility
                )
                PermissionRow(
                    title: "Microphone",
                    subtitle: nil,
                    granted: controller.microphoneGranted,
                    buttonTitle: controller.microphoneStatus == .denied ? "Open Settings" : "Allow",
                    action: controller.requestMicrophone
                )
                if controller.hotkeyText == "CapsLock" {
                    PermissionRow(
                        title: "Input Monitoring",
                        subtitle: "Relaunch after allowing",
                        granted: controller.inputMonitoringGranted,
                        buttonTitle: UserDefaults.standard.bool(forKey: "askedInputMonitoring") ? "Open Settings" : "Allow",
                        action: controller.requestInputMonitoring
                    )
                }
            } else {
                Text("Push-to-talk hotkey")
                    .font(.system(size: 12))
                    .foregroundStyle(.secondary)
                Button(action: controller.toggleCapture) {
                    Text(controller.capturing ? "Press key…" : controller.hotkeyDisplayText)
                }
                .buttonStyle(KeycapButtonStyle(capturing: controller.capturing))
                if let hint = controller.captureHint {
                    Text(hint)
                        .font(.system(size: 11))
                        .foregroundStyle(Color(nsColor: .systemOrange))
                } else if controller.capturing {
                    Text("Esc to cancel")
                        .font(.system(size: 11))
                        .foregroundStyle(.secondary)
                } else {
                    Text("Hold \(controller.hotkeyDisplayText), then release to paste")
                        .font(.system(size: 11))
                        .foregroundStyle(.secondary.opacity(0.7))
                }
            }
        }
        .padding(20)
        .frame(width: 340)
        .fixedSize(horizontal: true, vertical: true)
    }
}

struct KeycapButtonStyle: ButtonStyle {
    let capturing: Bool
    private let borderColor = Color(red: 90/255, green: 96/255, blue: 107/255)
    private let borderColorActive = Color(red: 170/255, green: 170/255, blue: 170/255)
    private let textColor = Color(red: 241/255, green: 241/255, blue: 241/255)
    private let topColor = Color(red: 48/255, green: 52/255, blue: 60/255)
    private let bottomColor = Color(red: 37/255, green: 41/255, blue: 48/255)

    func makeBody(configuration: Configuration) -> some View {
        let pressed = configuration.isPressed
        let border = capturing ? borderColorActive : borderColor
        return configuration.label
            .font(.system(size: 22, weight: .semibold))
            .tracking(0.4)
            .foregroundStyle(textColor)
            .padding(.horizontal, 22)
            .padding(.vertical, 8)
            .frame(minWidth: 150, minHeight: 54)
            .background {
                ZStack {
                    RoundedRectangle(cornerRadius: 10)
                        .fill(border)
                        .offset(y: pressed ? 1 : 2)
                    RoundedRectangle(cornerRadius: 10)
                        .fill(LinearGradient(colors: [topColor, bottomColor], startPoint: .top, endPoint: .bottom))
                }
            }
            .overlay(
                RoundedRectangle(cornerRadius: 10)
                    .strokeBorder(LinearGradient(colors: [Color.white.opacity(0.08), .clear], startPoint: .top, endPoint: .center), lineWidth: 1)
            )
            .overlay(
                RoundedRectangle(cornerRadius: 10)
                    .strokeBorder(border, lineWidth: 1)
            )
            .shadow(color: .black.opacity(0.25), radius: 4, x: 0, y: 2)
            .offset(y: pressed ? 1 : 0)
            .animation(.easeOut(duration: 0.08), value: pressed)
    }
}

private struct ModelSetupRow: View {
    @ObservedObject var controller: AppController

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            HStack(spacing: 8) {
                if controller.modelErrorText != nil {
                    Image(systemName: "exclamationmark.triangle.fill")
                        .foregroundStyle(Color(nsColor: .systemOrange))
                        .frame(width: 16)
                } else {
                    ProgressView()
                        .controlSize(.small)
                        .frame(width: 16, height: 16)
                }
                Text(controller.modelErrorText ?? controller.modelStatusText ?? "Downloading speech model…")
                    .font(.system(size: 11, weight: .medium))
                    .monospacedDigit()
                    .lineLimit(1)
                Spacer()
                if controller.modelErrorText != nil {
                    Button("Retry", action: controller.retryModel)
                        .controlSize(.small)
                }
            }
            if let pct = controller.modelProgress, controller.modelErrorText == nil {
                ProgressView(value: Double(pct), total: 100)
                    .progressViewStyle(.linear)
            }
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 8)
        .background(RoundedRectangle(cornerRadius: 8).fill(Color(nsColor: .controlBackgroundColor)))
        .overlay(RoundedRectangle(cornerRadius: 8).strokeBorder(Color(nsColor: .separatorColor), lineWidth: 1))
    }
}

private struct PermissionRow: View {
    let title: String
    let subtitle: String?
    let granted: Bool
    var buttonTitle = "Allow"
    let action: () -> Void

    var body: some View {
        HStack(spacing: 10) {
            Image(systemName: granted ? "checkmark.circle.fill" : "circle")
                .foregroundStyle(granted ? Color(nsColor: .systemGreen) : Color(nsColor: .systemOrange))
                .frame(width: 16)
            VStack(alignment: .leading, spacing: 1) {
                Text(title)
                    .font(.system(size: 11, weight: .medium))
                if let subtitle, !granted {
                    Text(subtitle)
                        .font(.system(size: 10))
                        .foregroundStyle(.secondary)
                }
            }
            Spacer()
            if granted {
                Text("Allowed")
                    .font(.system(size: 10))
                    .foregroundStyle(.secondary)
            } else {
                Button(buttonTitle, action: action)
                    .controlSize(.small)
            }
        }
        .padding(.horizontal, 12)
        .frame(height: 38)
        .background(RoundedRectangle(cornerRadius: 8).fill(Color(nsColor: .controlBackgroundColor)))
        .overlay(RoundedRectangle(cornerRadius: 8).strokeBorder(Color(nsColor: .separatorColor), lineWidth: 1))
    }
}
