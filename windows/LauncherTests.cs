using System;
using System.Diagnostics;
using System.IO;
using System.Linq;
using System.Reflection;
using System.Text;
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

        static string[] Received(string root)
        {
            string[] args = File.ReadAllLines(Path.Combine(root, "args"));
            string[] prefix = { "--distribution", Distro, "--cd", "~", "--exec",
                "/usr/bin/python3", "-I", "-S", "-B", "-X", "utf8", "-" };
            Check(args.Take(prefix.Length).SequenceEqual(prefix), "Unexpected WSL invocation: " + String.Join(" ", args));
            return args.Skip(prefix.Length).ToArray();
        }

        static string Decode(string value)
        {
            return Encoding.UTF8.GetString(Convert.FromBase64String(value));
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
            Check(!File.Exists(link) && !File.Exists(Path.Combine(root, "args")), "Bad digest reached WSL or changed Start.");

            launcher.Execute(Request.Parse("install", "--distro", Distro, "--archive", archive, "--sha256", sha.ToUpperInvariant(), "--quiet"));
            var received = Received(root);
            Check(received.Length == 3 && received[0] == "install" && Decode(received[1]) == archive.Replace('\\', '/') &&
                  received[2] == sha, "Archive path or digest changed.");
            using (var helper = Assembly.Load(File.ReadAllBytes(program)).GetManifestResourceStream("Globe.wsl.py"))
            using (var expected = new MemoryStream())
            {
                helper.CopyTo(expected);
                Check(expected.ToArray().SequenceEqual(File.ReadAllBytes(Path.Combine(root, "args.py"))),
                    "The Windows payload does not match the embedded helper.");
            }
            dynamic shell = Activator.CreateInstance(Type.GetTypeFromProgID("WScript.Shell", true));
            Check(File.Exists(link), "Start menu shortcut missing.");
            dynamic shortcut = shell.CreateShortcut(link);
            string launchArgs = "launch --distro \"" + Distro + "\"";
            Check(String.Equals((string)shortcut.TargetPath, program, StringComparison.OrdinalIgnoreCase) &&
                  (string)shortcut.Arguments == launchArgs, "Shortcut did not keep the launcher and distribution.");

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
            Check((string)shell.CreateShortcut(link).Arguments == launchArgs && Directory.GetFiles(menu).Length == 1,
                "Failed update changed the shortcut or left a partial file.");
            Environment.SetEnvironmentVariable(Failure, null);
            launcher.Execute(reuse);
            Check(Received(root).SequenceEqual(new[] { "check" }) &&
                  (string)shell.CreateShortcut(link).Arguments == launchArgs + " --installed", "Existing install was not selected.");
            var uninstall = Request.Parse("uninstall", "--distro", Distro, "--quiet");
            launcher.Execute(uninstall);
            launcher.Execute(uninstall);
            Check(Received(root).SequenceEqual(new[] { "uninstall" }) && !File.Exists(link), "Uninstall failed.");
            dynamic other = shell.CreateShortcut(link);
            other.TargetPath = program;
            other.Description = "An unrelated shortcut";
            other.Save();
            Reject<IOException>(() => launcher.Execute(uninstall));
            Reject<IOException>(() => launcher.Execute(reuse));
            Check(File.Exists(link), "Unrelated shortcut was removed.");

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
