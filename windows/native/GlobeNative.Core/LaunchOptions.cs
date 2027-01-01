using Globe.Native.Local;

namespace Globe.Native;

public enum LaunchAction
{
    ShowConnect,
    ConnectOrigin,
    OpenProject,
    ShowHelp
}

public sealed record LaunchOptions(LaunchAction Action, HostOrigin? Origin, bool Quiet, LocalProject? Project = null)
{
    public const string Usage =
        "GlobeNative.exe [--origin ORIGIN | --project FOLDER] [--quiet]\n" +
        "GlobeNative.exe --help\n\n" +
        "--project opens a folder on this PC and runs Claude Code or Codex there.\n" +
        "--origin connects to a private Globe --web-dist server over HTTPS or loopback.\n" +
        "Pass only the server origin (for example https://host:8443 or http://127.0.0.1:8790).\n" +
        "Never pass a one-time pairing link or token on the command line.";

    public static LaunchOptions Parse(params string[] args)
    {
        ArgumentNullException.ThrowIfNull(args);

        bool quiet = false;
        bool help = false;
        string? rawOrigin = null;
        string? rawProject = null;

        for (int i = 0; i < args.Length; i++)
        {
            string arg = args[i];
            if (arg is "--help" or "-h" or "/?")
            {
                if (args.Length != 1)
                {
                    throw new ArgumentException(Usage);
                }
                help = true;
            }
            else if (arg == "--quiet")
            {
                if (quiet) throw new ArgumentException(Usage);
                quiet = true;
            }
            else if (arg == "--origin")
            {
                if (rawOrigin is not null || i + 1 >= args.Length)
                {
                    throw new ArgumentException(Usage);
                }
                rawOrigin = args[++i];
            }
            else if (arg == "--project")
            {
                if (rawProject is not null || i + 1 >= args.Length)
                {
                    throw new ArgumentException(Usage);
                }
                rawProject = args[++i];
            }
            else if (!arg.StartsWith('-'))
            {
                if (rawOrigin is not null)
                {
                    throw new ArgumentException(Usage);
                }
                rawOrigin = arg;
            }
            else
            {
                throw new ArgumentException(Usage);
            }
        }

        if (help)
        {
            return new LaunchOptions(LaunchAction.ShowHelp, null, quiet);
        }

        if (rawProject is not null)
        {
            if (rawOrigin is not null)
            {
                throw new ArgumentException(Usage);
            }
            if (!LocalProject.TryOpen(rawProject, out LocalProject? project, out string projectError) || project is null)
            {
                throw new ArgumentException(projectError);
            }
            return new LaunchOptions(LaunchAction.OpenProject, null, quiet, project);
        }

        if (rawOrigin is null)
        {
            return new LaunchOptions(LaunchAction.ShowConnect, null, quiet);
        }

        if (!HostOrigin.TryParse(rawOrigin, out HostOrigin? origin, out string error) || origin is null)
        {
            throw new ArgumentException(error);
        }

        return new LaunchOptions(LaunchAction.ConnectOrigin, origin, quiet);
    }
}
