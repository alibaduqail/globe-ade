import Foundation

@main struct GlobeVoice {
    @MainActor static func main() {
        switch Array(CommandLine.arguments.dropFirst()) {
        case ["list"]: VoicePipe.write(Catalog())
        case ["voices"]: VoicePipe.write(SystemVoice.choices)
        case ["read"]: VoicePipe.listen(ReadAloud().receive)
        case ["dictate"]: VoicePipe.run(AppleSpeech())
        default: exit(64)
        }
    }
}
