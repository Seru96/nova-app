import Foundation
import Metal
import Tauri
import UIKit
import UniformTypeIdentifiers

struct StartModelsArgs: Decodable {
  /// Recibe `background` al salir de Nova y `memory` cuando iOS pide memoria.
  let onEvent: Channel
}

struct PickModelsArgs: Decodable {
  let folder: Bool
}

struct OpenModelsArgs: Decodable {
  let bookmark: String
}

struct ModelPathArgs: Decodable {
  let path: String
}

struct KeepAwakeArgs: Decodable {
  let on: Bool
}

struct ModelsStart: Encodable {
  let folder: String
  let gpu: UInt64
}

struct PickedModel: Encodable {
  let path: String
  let bookmark: String
}

struct PickedModels: Encodable {
  let items: [PickedModel]
}

private struct ModelFilesError: LocalizedError {
  let errorDescription: String?
}

/// Los modelos que el usuario tiene en la app Archivos. Se usan donde están:
/// aquí solo se pide y se guarda el permiso para leerlos.
@MainActor
final class ModelFiles: NSObject, UIDocumentPickerDelegate, UIAdaptivePresentationControllerDelegate {
  private var picking: Invoke?
  /// Cada acceso abierto hay que cerrarlo con la misma dirección.
  private var open: [String: URL] = [:]
  private var observers: [NSObjectProtocol] = []

  /// La carpeta «Modelos» de Nova, visible en Archivos y fuera de la copia de seguridad.
  func start(_ onEvent: Channel) throws -> ModelsStart {
    let documents = try FileManager.default.url(
      for: .documentDirectory, in: .userDomainMask, appropriateFor: nil, create: true)
    var folder = documents.appendingPathComponent("Modelos", isDirectory: true)
    try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
    var values = URLResourceValues()
    values.isExcludedFromBackup = true
    try folder.setResourceValues(values)

    let center = NotificationCenter.default
    observers.forEach(center.removeObserver)
    observers = [
      center.addObserver(forName: UIApplication.didEnterBackgroundNotification, object: nil, queue: .main) { _ in
        MainActor.assumeIsolated {
          Self.finishInBackground()
          try? onEvent.send("background")
        }
      },
      center.addObserver(forName: UIApplication.didReceiveMemoryWarningNotification, object: nil, queue: .main) { _ in
        try? onEvent.send("memory")
      },
    ]
    var gpu: UInt64 = 0
    if #available(iOS 16.0, *) { gpu = MTLCreateSystemDefaultDevice()?.recommendedMaxWorkingSetSize ?? 0 }
    return ModelsStart(folder: folder.path, gpu: gpu)
  }

  /// Unos segundos más para parar la respuesta, guardarla y soltar la memoria.
  private static func finishInBackground() {
    let app = UIApplication.shared
    var task = UIBackgroundTaskIdentifier.invalid
    let end = {
      guard task != .invalid else { return }
      app.endBackgroundTask(task)
      task = .invalid
    }
    task = app.beginBackgroundTask(withName: "Parar el modelo", expirationHandler: end)
    DispatchQueue.main.asyncAfter(deadline: .now() + 8, execute: end)
  }

  func pick(folder: Bool, _ invoke: Invoke) {
    guard picking == nil,
      let scene = UIApplication.shared.connectedScenes.compactMap({ $0 as? UIWindowScene })
        .first(where: { $0.activationState == .foregroundActive }),
      var presenter = scene.windows.first(where: { $0.isKeyWindow })?.rootViewController
    else {
      invoke.reject("No se pudo abrir la app Archivos.")
      return
    }
    while let next = presenter.presentedViewController { presenter = next }
    // Un GGUF no tiene tipo propio en iOS: se ofrece todo y Nova mira la extensión.
    let picker = UIDocumentPickerViewController(forOpeningContentTypes: [folder ? .folder : .item], asCopy: false)
    picker.delegate = self
    picker.presentationController?.delegate = self
    picking = invoke
    presenter.present(picker, animated: true)
  }

  func documentPicker(_ controller: UIDocumentPickerViewController, didPickDocumentsAt urls: [URL]) {
    let invoke = picking
    picking = nil
    do {
      invoke?.resolve(PickedModels(items: try urls.map(access)))
    } catch {
      invoke?.reject(error.localizedDescription)
    }
  }

  func documentPickerWasCancelled(_ controller: UIDocumentPickerViewController) {
    cancelled()
  }

  func presentationControllerDidDismiss(_ presentationController: UIPresentationController) {
    cancelled()
  }

  private func cancelled() {
    picking?.resolve(PickedModels(items: []))
    picking = nil
  }

  func reopen(_ bookmark: String) throws -> PickedModel {
    guard let data = Data(base64Encoded: bookmark) else {
      throw ModelFilesError(errorDescription: "El permiso guardado no es válido.")
    }
    var stale = false
    let url = try URL(resolvingBookmarkData: data, options: [], relativeTo: nil, bookmarkDataIsStale: &stale)
    let opened = try access(url)
    return stale ? opened : PickedModel(path: opened.path, bookmark: bookmark)
  }

  /// Abre el acceso y guarda el permiso para la próxima vez.
  private func access(_ url: URL) throws -> PickedModel {
    guard url.startAccessingSecurityScopedResource() else {
      throw ModelFilesError(errorDescription: "iOS no deja a Nova abrir «\(url.lastPathComponent)».")
    }
    do {
      let bookmark = try url.bookmarkData()
      if open[url.path] == nil {
        open[url.path] = url
      } else {
        url.stopAccessingSecurityScopedResource()
      }
      return PickedModel(path: url.path, bookmark: bookmark.base64EncodedString())
    } catch {
      url.stopAccessingSecurityScopedResource()
      throw error
    }
  }

  func close(_ path: String) {
    open.removeValue(forKey: path)?.stopAccessingSecurityScopedResource()
  }

  /// Leerlo de forma coordinada hace que iCloud Drive lo baje entero.
  nonisolated static func download(_ path: String) throws {
    var failure: NSError?
    NSFileCoordinator().coordinate(
      readingItemAt: URL(fileURLWithPath: path), options: .withoutChanges, error: &failure
    ) { _ in }
    if let failure { throw failure }
  }
}

extension DeviceModelPlugin {
  @objc public func startModels(_ invoke: Invoke) throws {
    let args = try invoke.parseArgs(StartModelsArgs.self)
    Task { @MainActor in
      do {
        invoke.resolve(try self.models.start(args.onEvent))
      } catch {
        invoke.reject("No se pudo preparar la carpeta de modelos: \(error.localizedDescription)")
      }
    }
  }

  @objc public func pickModels(_ invoke: Invoke) throws {
    let args = try invoke.parseArgs(PickModelsArgs.self)
    Task { @MainActor in self.models.pick(folder: args.folder, invoke) }
  }

  @objc public func openModels(_ invoke: Invoke) throws {
    let args = try invoke.parseArgs(OpenModelsArgs.self)
    Task { @MainActor in
      do {
        invoke.resolve(try self.models.reopen(args.bookmark))
      } catch {
        invoke.reject(error.localizedDescription)
      }
    }
  }

  @objc public func closeModels(_ invoke: Invoke) throws {
    let args = try invoke.parseArgs(ModelPathArgs.self)
    Task { @MainActor in
      self.models.close(args.path)
      invoke.resolve()
    }
  }

  @objc public func downloadModel(_ invoke: Invoke) throws {
    let args = try invoke.parseArgs(ModelPathArgs.self)
    DispatchQueue.global(qos: .userInitiated).async {
      do {
        try ModelFiles.download(args.path)
        invoke.resolve()
      } catch {
        invoke.reject("No se pudo descargar: \(error.localizedDescription)")
      }
    }
  }

  /// Mientras contesta, la pantalla no se apaga: al bloquearse, iOS para el modelo.
  @objc public func keepAwake(_ invoke: Invoke) throws {
    let args = try invoke.parseArgs(KeepAwakeArgs.self)
    Task { @MainActor in
      UIApplication.shared.isIdleTimerDisabled = args.on
      invoke.resolve()
    }
  }
}
