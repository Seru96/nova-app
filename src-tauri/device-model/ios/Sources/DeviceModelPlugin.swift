import Foundation
import Tauri
import UIKit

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

final class DeviceModelPlugin: Plugin {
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
