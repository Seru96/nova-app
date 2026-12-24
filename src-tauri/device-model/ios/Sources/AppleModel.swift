#if canImport(FoundationModels)
  import Foundation
  import FoundationModels
  import Tauri

  /// El modelo de Apple Intelligence. `SystemLanguageModel` siempre se ejecuta en
  /// el propio dispositivo; el de los servidores de Apple es otra clase, que Nova no usa.
  @available(iOS 26.0, *)
  enum AppleModel {

    static func status(_ device: String) -> DeviceStatus {
      let model = SystemLanguageModel.default
      switch model.availability {
      case .available:
        return DeviceStatus(
          device: device, available: true, detail: nil, model: name(model), contextSize: model.contextSize)
      case .unavailable(.deviceNotEligible):
        return .unavailable(
          device,
          "Este \(device) no puede usar Apple Intelligence. Hace falta un iPhone 15 Pro o posterior, o un iPad con chip M1 o A17 Pro o posterior. Si el tuyo lo es, comprueba que el idioma del dispositivo y el de Siri coinciden y que queda espacio libre."
        )
      case .unavailable(.appleIntelligenceNotEnabled):
        return .unavailable(
          device, "Apple Intelligence está apagado. Actívalo en Ajustes, Apple Intelligence y Siri.")
      case .unavailable(.modelNotReady):
        return .unavailable(
          device, "El modelo de Apple aún se está descargando o preparando. Deja el \(device) con wifi y cargando, y vuelve a probar más tarde.")
      case .unavailable:
        return .unavailable(device, "El modelo de Apple no está disponible ahora en este \(device).")
      }
    }

    private static func name(_ model: SystemLanguageModel) -> String {
      #if compiler(>=6.4)
        if #available(iOS 27.0, *) { return model.variant.displayName }
      #endif
      return "Apple Intelligence"
    }

    static func respond(_ args: GenerateArgs) async throws {
      let model = SystemLanguageModel.default
      var history = args.history[...]
      try await trim(&history, args, model)
      while true {
        let session = LanguageModelSession(
          model: model, transcript: Transcript(entries: entries(args.instructions, history)))
        var started = false
        do {
          for try await partial in session.streamResponse(to: args.prompt) {
            try Task.checkCancellation()
            started = true
            try args.onText.send(partial.content)
          }
          try Task.checkCancellation()
          return
        } catch where !started && !history.isEmpty && isTooLong(error) {
          // La cuenta era aproximada: se olvida la mitad más antigua.
          drop((history.count + 1) / 2, from: &history)
        }
      }
    }

    private static func entries(_ instructions: String, _ history: ArraySlice<Turn>) -> [Transcript.Entry] {
      func segments(_ text: String) -> [Transcript.Segment] { [.text(.init(content: text))] }
      return [.instructions(.init(segments: segments(instructions), toolDefinitions: []))]
        + history.map { turn in
          turn.role == "user"
            ? .prompt(.init(segments: segments(turn.text)))
            : .response(.init(assetIDs: [], segments: segments(turn.text)))
        }
    }

    /// Quita lo más antiguo hasta dejar sitio para la respuesta.
    private static func trim(
      _ history: inout ArraySlice<Turn>, _ args: GenerateArgs, _ model: SystemLanguageModel
    ) async throws {
      let room = model.contextSize - max(1000, model.contextSize / 4)
      while !history.isEmpty, try await tokens(args, history, model) > room {
        drop(2, from: &history)
      }
    }

    private static func tokens(
      _ args: GenerateArgs, _ history: ArraySlice<Turn>, _ model: SystemLanguageModel
    ) async throws -> Int {
      #if compiler(>=6.4)
        if #available(iOS 26.4, *) {
          return try await model.tokenCount(for: entries(args.instructions, history))
            + model.tokenCount(for: args.prompt)
        }
      #endif
      // En español salen algo más de tres letras por token.
      return (args.instructions.count + args.prompt.count + history.reduce(0) { $0 + $1.text.count }) / 3
    }

    /// Lo que queda tiene que empezar por el usuario.
    private static func drop(_ count: Int, from history: inout ArraySlice<Turn>) {
      history = history.dropFirst(count).drop { $0.role != "user" }
    }

    private static func isTooLong(_ error: Error) -> Bool {
      #if compiler(>=6.4)
        if #available(iOS 27.0, *), case LanguageModelError.contextSizeExceeded = error { return true }
      #endif
      if case LanguageModelSession.GenerationError.exceededContextWindowSize = error { return true }
      return false
    }

    static func describe(_ error: Error) -> String {
      if isTooLong(error) {
        return "Esto es demasiado largo para el modelo de este dispositivo. Prueba con un mensaje más corto o en una conversación nueva."
      }
      #if compiler(>=6.4)
        if #available(iOS 27.0, *) {
          switch error {
          case LanguageModelError.guardrailViolation, LanguageModelError.refusal: return refused
          case LanguageModelError.rateLimited: return busy
          case LanguageModelError.unsupportedLanguageOrLocale: return language
          case SystemLanguageModel.Error.assetsUnavailable: return missing
          default: break
          }
        }
      #endif
      switch error {
      case LanguageModelSession.GenerationError.guardrailViolation,
        LanguageModelSession.GenerationError.refusal:
        return refused
      case LanguageModelSession.GenerationError.rateLimited: return busy
      case LanguageModelSession.GenerationError.unsupportedLanguageOrLocale: return language
      case LanguageModelSession.GenerationError.assetsUnavailable: return missing
      default: return "El modelo de este dispositivo ha fallado: \(error.localizedDescription)"
      }
    }

    private static let refused = "El modelo de Apple no ha querido contestar a esto."
    private static let busy = "iOS ha limitado el modelo por ahora. Espera un momento con Nova abierta y repite."
    private static let language = "El modelo de Apple no admite este idioma."
    private static let missing = "El modelo de Apple no está listo. Puede que iOS aún lo esté descargando."
  }
#endif
