using System.Reflection;
using System.Windows.Forms;
using Globe.Native;
using Globe.Native.Local;

namespace Globe.Native.Desktop;

static class Program
{
    [STAThread]
    static int Main(string[] args)
    {
        bool quiet = args.Contains("--quiet", StringComparer.Ordinal);
        try
        {
            if (args is ["--quiet", "--check-version", var expected])
            {
                var actual = typeof(Program).Assembly
                    .GetCustomAttribute<AssemblyInformationalVersionAttribute>()?.InformationalVersion;
                Console.WriteLine(actual);
                return actual == expected ? 0 : 1;
            }
            if (args is ["--quiet", "--check-loader"])
            {
                return WebViewHost.CheckLoader() && WebViewHost.CheckLoader() ? 0 : 1;
            }
            LaunchOptions options = LaunchOptions.Parse(args);
            if (options.Action == LaunchAction.ShowHelp)
            {
                if (quiet)
                {
                    Console.WriteLine(LaunchOptions.Usage);
                }
                else
                {
                    MessageBox.Show(LaunchOptions.Usage, "Globe ADE", MessageBoxButtons.OK, MessageBoxIcon.Information);
                }
                return 0;
            }

            Application.SetHighDpiMode(HighDpiMode.PerMonitorV2);
            Application.EnableVisualStyles();
            Application.SetCompatibleTextRenderingDefault(false);

            var profiles = new ProfileStore(ProfileStore.DefaultRootDirectory());
            string version = typeof(Program).Assembly
                .GetCustomAttribute<AssemblyInformationalVersionAttribute>()?.InformationalVersion ?? "0.0.0";
            using var store = new LocalStore(LocalStore.DefaultRoot());
            var engine = new LocalEngine(store, LocalEngineOptions.For(version));
            using var form = new MainForm(options, profiles, engine);
            Application.Run(form);
            return 0;
        }
        catch (Exception ex) when (ex is ArgumentException or InvalidOperationException)
        {
            string safeMessage = WorkspacePolicy.RedactSensitiveText(ex.Message);
            if (quiet)
            {
                Console.Error.WriteLine(safeMessage);
            }
            else
            {
                MessageBox.Show(safeMessage, "Globe ADE", MessageBoxButtons.OK, MessageBoxIcon.Error);
            }
            return 1;
        }
    }
}
