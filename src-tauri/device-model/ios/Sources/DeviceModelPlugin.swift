import Foundation
import Tauri
import UIKit
import SafariServices

#if canImport(FoundationModels)
  import FoundationModels
#endif

struct Turn: Decodable {
  let role: String
  let text: String
}

final class GenerateArgs: Decodable {
  let id: String
  let instructions: String
  let history: [Turn]
  let prompt: String
  /// Recibe cada vez el texto completo escrito hasta ahora.
  let onText: Channel
}

struct CancelArgs: Decodable {
  let id: String
}

struct DeviceStatus: Encodable {
  /// «iPhone» o «iPad».
  let device: String
  let available: Bool
  /// Por qué no se puede usar, en palabras para el usuario.
  let detail: String?
  let model: String
  let contextSize: Int

  static func unavailable(_ device: String, _ detail: String) -> DeviceStatus {
    DeviceStatus(device: device, available: false, detail: detail, model: "", contextSize: 0)
  }
}

struct LoginArgs: Decodable {
  let url: URL
  let onClose: Channel
}

final class DeviceModelPlugin: Plugin, SFSafariViewControllerDelegate {
  @MainActor private var login: SFSafariViewController?
  @MainActor private var onClose: Channel?
  @MainActor lazy var models = ModelFiles()

  @objc public func openLogin(_ invoke: Invoke) throws {
    let args = try invoke.parseArgs(LoginArgs.self)
    Task { @MainActor in
      guard args.url.scheme == "https", args.url.host == "auth.openai.com", login == nil,
        let scene = UIApplication.shared.connectedScenes.compactMap({ $0 as? UIWindowScene })
          .first(where: { $0.activationState == .foregroundActive }),
        var presenter = scene.windows.first(where: { $0.isKeyWindow })?.rootViewController
      else {
        invoke.reject("No se pudo abrir el inicio de sesión.")
        return
      }
      while let next = presenter.presentedViewController { presenter = next }
      let browser = SFSafariViewController(url: args.url)
      browser.modalPresentationStyle = .fullScreen
      browser.delegate = self
      login = browser
      onClose = args.onClose
      presenter.present(browser, animated: true) { invoke.resolve() }
    }
  }

  @MainActor func safariViewControllerDidFinish(_ controller: SFSafariViewController) {
    guard controller === login else { return }
    login = nil
    try? onClose?.send("cerrado")
    onClose = nil
  }

  @objc public func closeLogin(_ invoke: Invoke) {
    Task { @MainActor in
      let browser = login
      login = nil
      onClose = nil
      browser?.delegate = nil
      browser?.dismiss(animated: true)
      invoke.resolve()
    }
  }

  @objc public func scanCode(_ invoke: Invoke) {
    Task { @MainActor in CodeScanner.present(invoke) }
  }

  private var running: [String: Task<Void, Never>] = [:]
  private let lock = NSLock()

  @objc public func status(_ invoke: Invoke) {
    Task { @MainActor in
      let device = UIDevice.current.userInterfaceIdiom == .pad ? "iPad" : "iPhone"
      #if canImport(FoundationModels)
        if #available(iOS 26.0, *) {
          invoke.resolve(AppleModel.status(device))
          return
        }
      #endif
      invoke.resolve(
        DeviceStatus.unavailable(
          device,
          "Hace falta iOS 26 o posterior. Actualiza este \(device) en Ajustes, General, Actualización de software."))
    }
  }

  @objc public func generate(_ invoke: Invoke) throws {
    let args = try invoke.parseArgs(GenerateArgs.self)
    #if canImport(FoundationModels)
      if #available(iOS 26.0, *) {
        // Con el cerrojo echado, la tarea no puede quitarse antes de apuntarse.
        lock.withLock {
          running[args.id] = Task {
            do {
              try await AppleModel.respond(args)
              invoke.resolve()
            } catch {
              invoke.reject(AppleModel.describe(error))
            }
            self.lock.withLock { _ = self.running.removeValue(forKey: args.id) }
          }
        }
        return
      }
    #endif
    invoke.reject("Este dispositivo no tiene un modelo que Nova pueda usar.")
  }

  @objc public func cancel(_ invoke: Invoke) throws {
    let args = try invoke.parseArgs(CancelArgs.self)
    lock.withLock { running[args.id] }?.cancel()
    invoke.resolve()
  }
}

@_cdecl("init_plugin_device_model")
func initPlugin() -> Plugin {
  DeviceModelPlugin()
}
