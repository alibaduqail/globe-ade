using Microsoft.Win32;
using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.Linq;
using System.Reflection;
using System.Security.Cryptography;
using System.Text;
using System.Text.RegularExpressions;
using System.Threading;
using System.Threading.Tasks;

namespace Globe
{
    enum Operation { Install, Link, Launch, LaunchInstalled, Uninstall }

    sealed class Request
    {
        internal const string Usage =
            "Globe.exe install --distro NAME (--archive FILE [--sha256 HASH] | --installed)\n" +
            "Globe.exe launch --distro NAME [--installed] [FOLDER]\n" +
            "Globe.exe uninstall --distro NAME\n\n" +
            "Add --quiet for unattended use. Run Globe.exe without arguments for setup.";

        internal readonly string Distro;
        internal readonly Operation Action;
        readonly string path;
        readonly string checksum;

        Request(string distro, Operation action, string path = null, string checksum = null)
        {
            Distro = distro;
            Action = action;
            this.path = path;
            this.checksum = checksum;
        }

        internal static bool ValidName(string name)
        {
            return name != null && Regex.IsMatch(name, @"\A[\p{L}\p{Nd}_][\p{L}\p{Nd}\p{M}._ -]{0,127}\z")
                && !name.EndsWith(" ") && !name.EndsWith(".");
        }

        internal static Request Parse(params string[] args)
        {
            string distro = null, folder = null, archive = null, hash = null;
            bool installed = false, quiet = false;
            for (int i = 1; i < args.Length; ++i)
            {
                string option = args[i];
                if (option == "--installed" && !installed) installed = true;
                else if (option == "--quiet" && !quiet) quiet = true;
                else if (option == "--distro" && distro == null && i + 1 < args.Length) distro = args[++i];
                else if (option == "--archive" && archive == null && i + 1 < args.Length) archive = args[++i];
                else if (option == "--sha256" && hash == null && i + 1 < args.Length) hash = args[++i];
                else if (!option.StartsWith("-") && folder == null && option.Length > 0) folder = option;
                else throw new ArgumentException(Usage);
            }
            if (!ValidName(distro))
                throw new ArgumentException("Specify a WSL 2 distribution with --distro. Run wsl.exe --list --verbose to see its name.");
            if (args[0] == "install" && folder == null)
            {
                if (installed && archive == null && hash == null)
                    return new Request(distro, Operation.Link);
                if (!installed && !String.IsNullOrWhiteSpace(archive))
                {
                    if (!archive.EndsWith(".tar.xz", StringComparison.Ordinal))
                        throw new ArgumentException("Choose the original Globe Linux .tar.xz archive.");
                    if (hash != null && !Regex.IsMatch(hash, @"\A[0-9a-fA-F]{64}\z"))
                        throw new ArgumentException("Supply the 64 hexadecimal digits of the Linux archive's SHA-256 checksum.");
                    return new Request(distro, Operation.Install, DrivePath(archive), hash);
                }
            }
            if (archive == null && hash == null)
            {
                if (args[0] == "uninstall" && !installed && folder == null)
                    return new Request(distro, Operation.Uninstall);
                if (args[0] == "launch")
                    return new Request(distro, installed ? Operation.LaunchInstalled : Operation.Launch,
                        folder == null ? null : Project(distro, folder));
            }
            throw new ArgumentException(Usage);
        }

        static string DrivePath(string value)
        {
            if (value.StartsWith(@"\\") || value.StartsWith("//"))
                throw new ArgumentException("Choose a local drive path.");
            string full = Path.GetFullPath(value);
            if (!Regex.IsMatch(full, @"\A[A-Za-z]:\\") || full.IndexOf(':', 2) != -1)
                throw new ArgumentException("Choose a local drive path.");
            return full;
        }

        static string Project(string distro, string path)
        {
            if (path.IndexOfAny(new[] { '\0', '\r', '\n' }) >= 0)
                throw new ArgumentException("The project path contains a line break or a null character.");
            if (path.StartsWith(@"\\") || path.StartsWith("//"))
            {
                var unc = Regex.Match(path.Replace('\\', '/'), @"\A//(?:wsl\.localhost|wsl\$)/([^/]+)(/.*)?\z",
                    RegexOptions.IgnoreCase | RegexOptions.CultureInvariant);
                if (!unc.Success || !String.Equals(unc.Groups[1].Value, distro, StringComparison.OrdinalIgnoreCase))
                    throw new ArgumentException("Choose a folder in the selected WSL distribution or on a local drive.");
                return unc.Groups[2].Success ? unc.Groups[2].Value : "/";
            }
            return path.StartsWith("/") ? path : DrivePath(path).Replace('\\', '/');
        }

        static string Encode(string value)
        {
            return Convert.ToBase64String(new UTF8Encoding(false, true).GetBytes(value));
        }

        // Only fixed words, a validated distribution name, base64 and hex cross
        // the Windows command line. A shell never interprets a project path.
        internal string Arguments()
        {
            string operation;
            switch (Action)
            {
                case Operation.Uninstall: operation = "uninstall"; break;
                case Operation.Link: operation = "check"; break;
                case Operation.Install:
                    if (new DriveInfo(Path.GetPathRoot(path)).DriveType == DriveType.Network)
                        throw new ArgumentException("Copy the release archive to a local drive first.");
                    string actual;
                    using (var input = File.OpenRead(path))
                    using (var sha = SHA256.Create())
                    {
                        if (input.Length == 0 || input.Length > 512L * 1024 * 1024)
                            throw new InvalidDataException("The archive is empty or larger than 512 MiB.");
                        actual = BitConverter.ToString(sha.ComputeHash(input)).Replace("-", "").ToLowerInvariant();
                    }
                    if (checksum != null && !String.Equals(actual, checksum, StringComparison.OrdinalIgnoreCase))
                        throw new InvalidDataException("The Linux archive does not match its SHA-256 checksum.");
                    operation = "install " + Encode(path.Replace('\\', '/')) + " " + actual;
                    break;
                default:
                    operation = Action == Operation.LaunchInstalled ? "launch-installed" : "launch";
                    if (path != null) operation += " " + Encode(path);
                    break;
            }
            return "--distribution \"" + Distro + "\" --cd ~ --exec /usr/bin/python3 -I -S -B -X utf8 - " + operation;
        }
    }

    static class Wsl
    {
        internal static string[] Distributions()
        {
            // System32 also contains an installation stub on PCs without WSL.
            using (var services = Registry.LocalMachine.OpenSubKey(@"SYSTEM\CurrentControlSet\Services"))
            using (var store = services == null ? null : services.OpenSubKey("WSLService"))
            using (var inbox = services == null ? null : services.OpenSubKey("LxssManager"))
            using (var list = Registry.CurrentUser.OpenSubKey(@"Software\Microsoft\Windows\CurrentVersion\Lxss"))
            {
                if ((store == null && inbox == null) || list == null)
                    throw new InvalidOperationException("Set up WSL 2, WSLg and a Linux distribution before using Globe.");
                var names = new List<string>();
                foreach (string key in list.GetSubKeyNames())
                {
                    using (var distro = list.OpenSubKey(key))
                    {
                        if (distro == null || !Object.Equals(distro.GetValue("Version"), 2)) continue;
                        string name = distro.GetValue("DistributionName") as string;
                        if (Request.ValidName(name)) names.Add(name);
                    }
                }
                if (names.Count == 0)
                    throw new InvalidOperationException("No WSL 2 distribution found. Check wsl.exe --list --verbose.");
                return names.OrderBy(name => name, StringComparer.OrdinalIgnoreCase).ToArray();
            }
        }

        internal static void Run(Request request)
        {
            if (!Distributions().Contains(request.Distro, StringComparer.OrdinalIgnoreCase))
                throw new InvalidOperationException("WSL 2 does not have this distribution. Check wsl.exe --list --verbose.");
            Invoke(Path.Combine(Environment.SystemDirectory, "wsl.exe"), request,
                request.Action == Operation.Install ? 300000 : 60000);
        }

        internal static void Invoke(string executable, Request request, int timeout)
        {
            if (!File.Exists(executable))
                throw new FileNotFoundException("Cannot find wsl.exe. Set up WSL 2 and WSLg before using Globe.");
            var start = new ProcessStartInfo(executable, request.Arguments()) {
                WorkingDirectory = Environment.SystemDirectory,
                CreateNoWindow = true, UseShellExecute = false,
                RedirectStandardInput = true, RedirectStandardOutput = true, RedirectStandardError = true,
                StandardOutputEncoding = Encoding.UTF8, StandardErrorEncoding = Encoding.UTF8
            };
            using (var process = Process.Start(start))
            {
                var output = process.StandardOutput.ReadToEndAsync();
                var errors = process.StandardError.ReadToEndAsync();
                var send = Task.Run(() => {
                    try
                    {
                        using (var input = process.StandardInput.BaseStream)
                        using (var helper = Assembly.GetExecutingAssembly().GetManifestResourceStream("Globe.wsl.py"))
                            helper.CopyTo(input);
                    }
                    catch (IOException) { /* An early WSL failure closes stdin. Check the exit status below. */ }
                });
                if (!process.WaitForExit(timeout))
                {
                    try { process.Kill(); } catch (InvalidOperationException) { }
                    throw new TimeoutException("WSL took too long. Check the selected distribution and try again.");
                }
                if (!Task.WaitAll(new Task[] { output, errors, send }, 5000))
                    throw new IOException("WSL did not finish sending its result.");
                if (process.ExitCode == 0 && output.Result.Split('\n').Any(line => line.TrimEnd() == "Globe ADE OK")) return;
                const string prefix = "Globe ADE: ";
                string message = errors.Result.Split('\n').FirstOrDefault(line => line.StartsWith(prefix, StringComparison.Ordinal));
                throw new InvalidOperationException(message != null ? message.Substring(prefix.Length).TrimEnd() :
                    "Could not run Globe in " + request.Distro + ". Check WSLg and /usr/bin/python3 (3.9 or later with lzma).");
            }
        }
    }

    sealed class Launcher
    {
        const string Description = "Globe ADE via WSLg";
        readonly string programs;
        readonly string executable;
        readonly Action<Request> run;

        internal Launcher(string programs, string executable, Action<Request> run)
        {
            this.programs = programs;
            this.executable = executable;
            this.run = run;
        }

        internal void Execute(Request request)
        {
            if (request.Action == Operation.Launch || request.Action == Operation.LaunchInstalled)
            {
                run(request);
                return;
            }
            bool first;
            using (var gate = new Mutex(false, @"Local\Globe.ADE.Setup." + request.Distro.ToUpperInvariant(), out first))
            {
                if (!first) throw new InvalidOperationException("Globe setup is already running for this distribution.");
                UpdateShortcut(request);
            }
        }

        void UpdateShortcut(Request request)
        {
            if (String.IsNullOrEmpty(programs)) throw new IOException("Windows could not find your Start menu.");
            string link = Path.Combine(programs, "Globe ADE (" + request.Distro + ").lnk");
            dynamic shell = Activator.CreateInstance(Type.GetTypeFromProgID("WScript.Shell", true));
            bool exists = File.Exists(link);
            if (exists && ((File.GetAttributes(link) & FileAttributes.ReparsePoint) != 0 ||
                (string)shell.CreateShortcut(link).Description != Description))
                throw new IOException("Another shortcut already uses " + link + ". Rename it before running setup.");
            if (request.Action == Operation.Uninstall)
            {
                run(request);
                if (exists) File.Delete(link);
                return;
            }
            Directory.CreateDirectory(programs);
            string temporary = Path.Combine(programs, Guid.NewGuid().ToString("N") + ".lnk");
            try
            {
                dynamic shortcut = shell.CreateShortcut(temporary);
                shortcut.TargetPath = executable;
                shortcut.WorkingDirectory = Path.GetDirectoryName(executable);
                shortcut.Description = Description;
                shortcut.Arguments = "launch --distro \"" + request.Distro + "\"" +
                    (request.Action == Operation.Link ? " --installed" : "");
                shortcut.Save();
                if (!File.Exists(temporary)) throw new IOException("Windows could not create a Start menu shortcut.");
                run(request);
                if (exists) File.Replace(temporary, link, null);
                else File.Move(temporary, link);
            }
            finally { File.Delete(temporary); }
        }
    }
}
