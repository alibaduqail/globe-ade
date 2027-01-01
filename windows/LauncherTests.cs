using System;
using System.Diagnostics;
using System.IO;
using System.Linq;
using System.Reflection;
using System.Runtime.InteropServices;
using System.Runtime.InteropServices.ComTypes;
using System.Text;
using System.Threading.Tasks;
using System.Windows.Forms;

namespace Globe
{
    // In child mode this executable stands in for wsl.exe. The actual Windows
    // argument parser and pipes transport the request, even on a host without WSL.
    static class LauncherTests
    {
        const string Distro = "Ubuntu 開発 24.04";
        const string Record = "GLOBE_TEST_RECORD";
        const string Failure = "GLOBE_TEST_FAILURE";

        [STAThread]
        static int Main(string[] args)
        {
            if (args.Length > 0) return Stub(args);
            string root = Path.Combine(Path.GetTempPath(), "Globe 日本語 & $ '" + Guid.NewGuid().ToString("N"));
            Directory.CreateDirectory(root);
            try
            {
                Environment.SetEnvironmentVariable(Record, Path.Combine(root, "args"));
                Environment.SetEnvironmentVariable(Failure, null);
                Run(root);
                Console.WriteLine("Globe launcher tests passed (Windows process, shortcuts, setup and error handling).");
                return 0;
            }
            catch (Exception error)
            {
                Console.Error.WriteLine(error);
                return 1;
            }
            finally { Directory.Delete(root, true); }
        }

        static int Stub(string[] args)
        {
            string file = Environment.GetEnvironmentVariable(Record);
            File.WriteAllLines(file, args);
            using (var stream = File.Create(file + ".py")) Console.OpenStandardInput().CopyTo(stream);
            string failure = Environment.GetEnvironmentVariable(Failure);
            if (failure == "no-acknowledgement") return 0;
            if (failure != null)
            {
                Console.Error.WriteLine("Globe ADE: Simulated setup failure.");
                return 1;
            }
            Console.WriteLine("Globe ADE OK");
            return 0;
        }

        static void Check(bool success, string message)
        {
            if (!success) throw new Exception(message);
        }

        static void Reject<T>(Action action) where T : Exception
        {
            try { action(); }
            catch (T) { return; }
            throw new Exception("Expected " + typeof(T).Name);
        }

        static string[] Received(string root, string distro = Distro)
        {
            string[] args = File.ReadAllLines(Path.Combine(root, "args"));
            string[] prefix = { "--distribution", distro, "--cd", "~", "--exec",
                "/usr/bin/python3", "-I", "-S", "-B", "-X", "utf8", "-" };
            Check(args.Take(prefix.Length).SequenceEqual(prefix), "Unexpected WSL invocation: " + String.Join(" ", args));
            return args.Skip(prefix.Length).ToArray();
        }

        static string Decode(string value)
        {
            return Encoding.UTF8.GetString(Convert.FromBase64String(value));
        }

        static void CheckShortcut(string file, string program, string arguments)
        {
            Check(File.Exists(file), "Start menu shortcut missing: " + file);
            var link = (IShellLinkW)new ShellLink();
            try
            {
                ((IPersistFile)link).Load(file, 0);
                var value = new StringBuilder(1024);
                link.GetPath(value, value.Capacity, IntPtr.Zero, 0);
                Check(String.Equals(value.ToString(), program, StringComparison.OrdinalIgnoreCase),
                    "Wrong shortcut target: " + value);
                link.GetWorkingDirectory(value, value.Capacity);
                Check(String.Equals(value.ToString(), Path.GetDirectoryName(program), StringComparison.OrdinalIgnoreCase),
                    "Wrong shortcut working directory: " + value);
                link.GetArguments(value, value.Capacity);
                Check(value.ToString() == arguments, "Wrong shortcut arguments: " + value);
                link.GetDescription(value, value.Capacity);
                Check(value.ToString() == "Globe ADE via WSLg", "Wrong shortcut description: " + value);
            }
            finally { Marshal.ReleaseComObject(link); }
        }

        static void Run(string root)
        {
            string stub = Assembly.GetExecutingAssembly().Location;
            string program = Path.Combine(root, "Globe.exe");
            File.Copy(Path.Combine(Path.GetDirectoryName(stub), "Globe.exe"), program);
            string menu = Path.Combine(root, "Start menu");
            string link = Path.Combine(menu, "Globe ADE (" + Distro + ").lnk");
            var launcher = new Launcher(menu, program, r => Wsl.Invoke(stub, r, 15000));

            foreach (string name in new[] { "", "--help", "-d", "..", "bad/name", "a\nb", "name\t", "bad\"name", "a & b" })
                Reject<ArgumentException>(() => Request.Parse("launch", "--distro", name));
            Reject<ArgumentException>(() => Request.Parse("install", "--distro", Distro));
            Reject<ArgumentException>(() => Request.Parse("launch", "--distro", Distro, "--distro", "Debian"));
            Reject<ArgumentException>(() => Request.Parse("launch", "--distro", Distro, @"\\wsl$\Debian\home\me"));
            Reject<ArgumentException>(() => Request.Parse("launch", "--distro", Distro, @"\\server\share\file"));
            Reject<ArgumentException>(() => Request.Parse("launch", "--distro", Distro, "one", "two"));
            Reject<ArgumentException>(() => Request.Parse("install", "--distro", Distro, "--installed", "--archive", "file"));
            Reject<ArgumentException>(() => Request.Parse("install", "--distro", Distro, "--archive", "bad.zip"));
            Reject<ArgumentException>(() => Request.Parse("install", "--distro", Distro, "--archive", "file.tar.xz", "--sha256", "bad"));
            Reject<FileNotFoundException>(() => Wsl.Invoke(Path.Combine(root, "missing.exe"), Request.Parse("launch", "--distro", Distro), 15000));

            string archive = Path.Combine(root, "globe-0.3.0-linux-x86_64.tar.xz");
            File.WriteAllBytes(archive, new byte[] { 97, 98, 99 });
            const string sha = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
            Reject<InvalidDataException>(() => launcher.Execute(Request.Parse("install", "--distro", Distro,
                "--archive", archive, "--sha256", new string('0', 64))));
            Check((!Directory.Exists(menu) || Directory.GetFiles(menu).Length == 0) &&
                  !File.Exists(Path.Combine(root, "args")), "Bad digest reached WSL or changed Start.");

            launcher.Execute(Request.Parse("install", "--distro", Distro, "--archive", archive, "--sha256", sha.ToUpperInvariant(), "--quiet"));
            var received = Received(root);
            Check(received.Length == 3 && received[0] == "install" && Decode(received[1]) == archive.Replace('\\', '/') &&
                  received[2] == sha, "Archive path or digest changed.");
            using (var helper = Assembly.Load(File.ReadAllBytes(program)).GetManifestResourceStream("Globe.wsl.py"))
            using (var expected = new MemoryStream())
            {
                helper.CopyTo(expected);
                // Framework's redirected standard input can emit a UTF-8 BOM
                // before BaseStream is available. Python accepts that prefix.
                byte[] payload = File.ReadAllBytes(Path.Combine(root, "args.py"));
                byte[] source = expected.ToArray();
                byte[] bom = Encoding.UTF8.GetPreamble();
                Check(source.SequenceEqual(payload) || bom.Concat(source).SequenceEqual(payload),
                    "The Windows payload does not match the embedded helper. Expected " +
                    source.Length + " bytes, received " + payload.Length + ", prefix " +
                    BitConverter.ToString(payload, 0, Math.Min(payload.Length, 4)));
            }
            string launchArgs = "launch --distro \"" + Distro + "\"";
            CheckShortcut(link, program, launchArgs);

            // These two names collapse to the same text in a Western ANSI code page.
            const string second = "Ubuntu 開始 24.04";
            string secondLink = Path.Combine(menu, "Globe ADE (" + second + ").lnk");
            var firstLink = File.ReadAllBytes(link);
            Task.Run(() => launcher.Execute(Request.Parse("install", "--distro", second, "--installed")))
                .GetAwaiter().GetResult();
            Check(Received(root, second).SequenceEqual(new[] { "check" }), "Setup checked another distribution.");
            CheckShortcut(secondLink, program, "launch --distro \"" + second + "\" --installed");
            launcher.Execute(Request.Parse("uninstall", "--distro", second));
            Check(Received(root, second).SequenceEqual(new[] { "uninstall" }) && !File.Exists(secondLink) &&
                  firstLink.SequenceEqual(File.ReadAllBytes(link)), "Setup changed another distribution's shortcut.");

            launcher.Execute(Request.Parse("launch", "--distro", Distro));
            Check(Received(root).SequenceEqual(new[] { "launch" }), "Launch invented a project.");
            foreach (string project in new[] {
                root + @"\Work & $(touch test); O'Brien", "/home/me/日本語 ' $ & ;  ",
                @"\\wsl.localhost\" + Distro + @"\home\me\日本語 ' $ & ;  ", @"\\wsl$\" + Distro + @"\home\me\日本語 ' $ & ;  "
            })
            {
                launcher.Execute(Request.Parse("launch", "--distro", Distro, "--installed", project));
                var args = Received(root);
                string expected = project.StartsWith(@"\\") ? "/home/me/日本語 ' $ & ;  " : project.Replace('\\', '/');
                Check(args.Length == 2 && args[0] == "launch-installed" && Decode(args[1]) == expected,
                    "Project argument did not survive Windows process creation.");
            }

            Environment.SetEnvironmentVariable(Failure, "1");
            var reuse = Request.Parse("install", "--distro", Distro, "--installed");
            Reject<InvalidOperationException>(() => launcher.Execute(reuse));
            Environment.SetEnvironmentVariable(Failure, "no-acknowledgement");
            Reject<InvalidOperationException>(() => launcher.Execute(reuse));
            Check(firstLink.SequenceEqual(File.ReadAllBytes(link)) && Directory.GetFiles(menu).Length == 1,
                "Failed update changed the shortcut or left a partial file.");
            Environment.SetEnvironmentVariable(Failure, null);
            launcher.Execute(reuse);
            Check(Received(root).SequenceEqual(new[] { "check" }), "Existing install was not selected.");
            CheckShortcut(link, program, launchArgs + " --installed");
            var uninstall = Request.Parse("uninstall", "--distro", Distro, "--quiet");
            launcher.Execute(uninstall);
            launcher.Execute(uninstall);
            Check(Received(root).SequenceEqual(new[] { "uninstall" }) && !File.Exists(link), "Uninstall failed.");
            Shortcut.Save(link, program, "An unrelated shortcut", "--help");
            var unrelated = File.ReadAllBytes(link);
            File.Delete(Path.Combine(root, "args"));
            Reject<IOException>(() => launcher.Execute(uninstall));
            Reject<IOException>(() => launcher.Execute(reuse));
            Check(unrelated.SequenceEqual(File.ReadAllBytes(link)) && !File.Exists(Path.Combine(root, "args")),
                "An unrelated shortcut was changed or setup reached WSL.");

            using (var setup = new Setup(launcher, new[] { Distro, "Debian" }))
            {
                var list = setup.Controls[0].Controls.OfType<ComboBox>().Single();
                Check(list.SelectedIndex == -1, "Setup silently chose one of multiple distributions.");
            }
            using (var invalid = Process.Start(new ProcessStartInfo(program, "install --quiet") {
                UseShellExecute = false, CreateNoWindow = true, RedirectStandardError = true
            }))
            {
                if (!invalid.WaitForExit(10000))
                {
                    invalid.Kill();
                    throw new Exception("Quiet setup blocked on a dialog.");
                }
                Check(invalid.ExitCode == 1, "Invalid unattended setup succeeded.");
            }
        }
    }
}
