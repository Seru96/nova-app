import AVFoundation
import Tauri
import UIKit

struct ScannedCode: Encodable {
  /// Nada si el usuario ha cerrado la cámara.
  let link: String?
}

/// Lee con la cámara el código QR que enseña Nova en el ordenador.
@MainActor
final class CodeScanner: UIViewController, @preconcurrency AVCaptureMetadataOutputObjectsDelegate {
  private static weak var current: CodeScanner?

  private let invoke: Invoke
  private let camera: AVCaptureDevice
  private let session = AVCaptureSession()
  private let preview = AVCaptureVideoPreviewLayer()
  private let hint = UILabel()
  private var finished = false
  /// Encender y apagar la cámara bloquea: nunca en el hilo de la interfaz.
  private let queue = DispatchQueue(label: "com.nova.scanner")

  static func present(_ invoke: Invoke) {
    guard current == nil else {
      invoke.reject("La cámara ya está abierta.")
      return
    }
    guard let camera = AVCaptureDevice.default(for: .video) else {
      invoke.reject("Este dispositivo no tiene una cámara que Nova pueda usar. Escribe los datos a mano.")
      return
    }
    Task { @MainActor in
      guard await AVCaptureDevice.requestAccess(for: .video) else {
        invoke.reject("Nova no tiene permiso para usar la cámara. Actívalo en Ajustes, Nova, Cámara.")
        return
      }
      guard current == nil,
        let scene = UIApplication.shared.connectedScenes.compactMap({ $0 as? UIWindowScene })
          .first(where: { $0.activationState != .background && $0.activationState != .unattached }),
        var presenter = (scene.windows.first(where: { $0.isKeyWindow }) ?? scene.windows.first)?.rootViewController
      else {
        invoke.reject("No se pudo abrir la cámara.")
        return
      }
      while let next = presenter.presentedViewController { presenter = next }
      let scanner = CodeScanner(invoke, camera)
      do {
        try scanner.prepare()
      } catch {
        invoke.reject("No se pudo abrir la cámara: \(error.localizedDescription)")
        return
      }
      current = scanner
      scanner.modalPresentationStyle = .fullScreen
      presenter.present(scanner, animated: true)
    }
  }

  private init(_ invoke: Invoke, _ camera: AVCaptureDevice) {
    self.invoke = invoke
    self.camera = camera
    super.init(nibName: nil, bundle: nil)
  }

  required init?(coder: NSCoder) { nil }

  private func prepare() throws {
    let input = try AVCaptureDeviceInput(device: camera)
    let output = AVCaptureMetadataOutput()
    guard session.canAddInput(input), session.canAddOutput(output) else {
      throw AVError(.sessionConfigurationChanged)
    }
    session.beginConfiguration()
    session.addInput(input)
    session.addOutput(output)
    // En el iPad, también con otra app al lado.
    if #available(iOS 16.0, *), session.isMultitaskingCameraAccessSupported {
      session.isMultitaskingCameraAccessEnabled = true
    }
    session.commitConfiguration()
    guard output.availableMetadataObjectTypes.contains(.qr) else {
      throw AVError(.sessionConfigurationChanged)
    }
    output.setMetadataObjectsDelegate(self, queue: .main)
    output.metadataObjectTypes = [.qr]
  }

  override func viewDidLoad() {
    super.viewDidLoad()
    view.backgroundColor = .black
    preview.session = session
    preview.videoGravity = .resizeAspectFill
    view.layer.addSublayer(preview)

    hint.text = "Apunta al código QR de tu ordenador. Está en Ajustes, Este dispositivo."
    hint.font = .preferredFont(forTextStyle: .body)
    hint.adjustsFontForContentSizeCategory = true
    hint.textColor = .white
    hint.textAlignment = .center
    hint.numberOfLines = 0

    let close = UIButton(type: .system, primaryAction: UIAction(title: "Cancelar") { [weak self] _ in self?.finish(nil) })
    close.titleLabel?.font = .preferredFont(forTextStyle: .headline)
    close.tintColor = .white

    let panel = UIStackView(arrangedSubviews: [hint, close])
    panel.axis = .vertical
    panel.spacing = 12
    panel.isLayoutMarginsRelativeArrangement = true
    panel.directionalLayoutMargins = .init(top: 16, leading: 20, bottom: 12, trailing: 20)
    panel.backgroundColor = UIColor.black.withAlphaComponent(0.7)
    panel.layer.cornerRadius = 16
    panel.translatesAutoresizingMaskIntoConstraints = false
    view.addSubview(panel)
    let width = panel.widthAnchor.constraint(equalTo: view.widthAnchor, constant: -40)
    width.priority = .defaultHigh
    NSLayoutConstraint.activate([
      width,
      panel.widthAnchor.constraint(lessThanOrEqualToConstant: 420),
      panel.centerXAnchor.constraint(equalTo: view.centerXAnchor),
      panel.bottomAnchor.constraint(equalTo: view.safeAreaLayoutGuide.bottomAnchor, constant: -20),
      close.heightAnchor.constraint(greaterThanOrEqualToConstant: 44),
    ])
  }

  override func viewDidLayoutSubviews() {
    super.viewDidLayoutSubviews()
    preview.frame = view.bounds
    guard let connection = preview.connection, connection.isVideoOrientationSupported else { return }
    switch view.window?.windowScene?.interfaceOrientation {
    case .landscapeLeft: connection.videoOrientation = .landscapeLeft
    case .landscapeRight: connection.videoOrientation = .landscapeRight
    case .portraitUpsideDown: connection.videoOrientation = .portraitUpsideDown
    default: connection.videoOrientation = .portrait
    }
  }

  override func viewWillAppear(_ animated: Bool) {
    super.viewWillAppear(animated)
    queue.async { [session] in session.startRunning() }
  }

  override func viewDidDisappear(_ animated: Bool) {
    super.viewDidDisappear(animated)
    finish(nil)
  }

  func metadataOutput(
    _ output: AVCaptureMetadataOutput, didOutput objects: [AVMetadataObject], from connection: AVCaptureConnection
  ) {
    let texts = objects.compactMap { ($0 as? AVMetadataMachineReadableCodeObject)?.stringValue }
    if let link = texts.first(where: { $0.hasPrefix("nova://pair?") }) {
      finish(link)
    } else if !texts.isEmpty {
      hint.text = "Ese código no es de Nova. Busca el de Ajustes, Este dispositivo, en tu ordenador."
    }
  }

  private func finish(_ link: String?) {
    guard !finished else { return }
    finished = true
    queue.async { [session] in session.stopRunning() }
    if link != nil { UINotificationFeedbackGenerator().notificationOccurred(.success) }
    let reply = { [invoke] in
      CodeScanner.current = nil
      invoke.resolve(ScannedCode(link: link))
    }
    if presentingViewController != nil && !isBeingDismissed {
      dismiss(animated: true, completion: reply)
    } else {
      reply()
    }
  }
}
