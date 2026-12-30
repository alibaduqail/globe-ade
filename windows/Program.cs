using System;
using System.Drawing;
using System.Linq;
using System.Reflection;
using System.Threading.Tasks;
using System.Windows.Forms;

[assembly: AssemblyTitle("Globe ADE")]
[assembly: AssemblyProduct("Globe ADE")]
[assembly: AssemblyDescription("Windows launcher for Globe ADE on WSLg")]

namespace Globe
{
    static class Program
    {
        [STAThread]
        static int Main(string[] args)
        {
            bool quiet = args.Contains("--quiet");
            try
            {
                Application.EnableVisualStyles();
                Application.SetCompatibleTextRenderingDefault(false);
                var launcher = new Launcher(Environment.GetFolderPath(Environment.SpecialFolder.Programs),
                    Application.ExecutablePath, Wsl.Run);
                if (args.Length == 0)
                {
                    using (var setup = new Setup(launcher, Wsl.Distributions()))
                        setup.ShowDialog();
                    return 0;
                }
                if (args.Length == 1 && args[0] == "--help")
                {
                    MessageBox.Show(Request.Usage, "Globe ADE", MessageBoxButtons.OK, MessageBoxIcon.Information);
                    return 0;
                }
                var request = Request.Parse(args);
                launcher.Execute(request);
                if (!quiet && request.Action != Operation.Launch && request.Action != Operation.LaunchInstalled)
                    MessageBox.Show(Result(request), "Globe ADE", MessageBoxButtons.OK, MessageBoxIcon.Information);
                return 0;
            }
            catch (Exception error)
            {
                if (quiet) Console.Error.WriteLine(error.Message);
                else MessageBox.Show(error.Message, "Globe ADE", MessageBoxButtons.OK, MessageBoxIcon.Error);
                return 1;
            }
        }

        internal static string Result(Request request)
        {
            if (request.Action == Operation.Uninstall)
                return "Removed Globe ADE for " + request.Distro + ". Your projects and chats are unchanged.";
            return "Open Globe ADE (" + request.Distro + ") from Start.\n\nKeep Globe.exe in this folder so the shortcut works.";
        }
    }

    sealed class Setup : Form
    {
        readonly ComboBox distros = new ComboBox { DropDownStyle = ComboBoxStyle.DropDownList, Dock = DockStyle.Fill };
        readonly TextBox archive = new TextBox { Dock = DockStyle.Fill };
        readonly Button browse = new Button { Text = "&Browse…", AutoSize = true };
        readonly RadioButton installed = new RadioButton { Text = "Use the existing ~/.local/bin/globe-ade", AutoSize = true };
        readonly Button install = new Button { Text = "&Install", AutoSize = true };
        readonly Button remove = new Button { Text = "&Uninstall", AutoSize = true };
        readonly Launcher launcher;

        internal Setup(Launcher launcher, string[] names)
        {
            this.launcher = launcher;
            Text = "Set up Globe ADE";
            Icon = System.Drawing.Icon.ExtractAssociatedIcon(Application.ExecutablePath);
            StartPosition = FormStartPosition.CenterScreen;
            FormBorderStyle = FormBorderStyle.FixedDialog;
            MaximizeBox = false;
            MinimizeBox = false;
            Font = SystemFonts.MessageBoxFont;
            AutoScaleMode = AutoScaleMode.Font;
            AutoSize = true;
            AutoSizeMode = AutoSizeMode.GrowAndShrink;

            var layout = new TableLayoutPanel {
                AutoSize = true, AutoSizeMode = AutoSizeMode.GrowAndShrink,
                Padding = new Padding(18), ColumnCount = 2, Dock = DockStyle.Fill,
                MinimumSize = new Size(500, 0)
            };
            layout.ColumnStyles.Add(new ColumnStyle(SizeType.Percent, 100));
            layout.ColumnStyles.Add(new ColumnStyle(SizeType.AutoSize));
            AddRow(layout, new Label { Text = "WSL 2 distribution", AutoSize = true });
            distros.Items.AddRange(names);
            if (names.Length == 1) distros.SelectedIndex = 0;
            AddRow(layout, distros);
            var fromArchive = new RadioButton { Text = "Install from a local Linux release archive", AutoSize = true, Checked = true };
            fromArchive.Margin = new Padding(3, 14, 3, 3);
            AddRow(layout, fromArchive);
            int row = layout.RowCount++;
            layout.Controls.Add(archive, 0, row);
            layout.Controls.Add(browse, 1, row);
            AddRow(layout, installed);
            AddRow(layout, new Label {
                Text = "Globe opens through WSLg. Its Start menu shortcut uses this copy of Globe.exe.\n" +
                    "Keep it here. Setup uses your existing Linux distribution.",
                Margin = new Padding(3, 14, 3, 14), AutoSize = true,
            });
            var buttons = new FlowLayoutPanel { AutoSize = true, Anchor = AnchorStyles.Right, WrapContents = false };
            var cancel = new Button { Text = "Cancel", DialogResult = DialogResult.Cancel, AutoSize = true };
            buttons.Controls.AddRange(new Control[] { remove, cancel, install });
            AddRow(layout, buttons);
            Controls.Add(layout);
            AcceptButton = install;
            CancelButton = cancel;

            browse.Click += delegate {
                using (var open = new OpenFileDialog { Title = "Choose a Globe Linux release", Filter = "Globe Linux release|*.tar.xz" })
                    if (open.ShowDialog(this) == DialogResult.OK) archive.Text = open.FileName;
            };
            installed.CheckedChanged += delegate {
                archive.Enabled = browse.Enabled = !installed.Checked;
                EnableActions();
            };
            distros.SelectedIndexChanged += delegate { EnableActions(); };
            archive.TextChanged += delegate { EnableActions(); };
            install.Click += async delegate { await Apply(false); };
            remove.Click += async delegate { await Apply(true); };
            FormClosing += delegate(object sender, FormClosingEventArgs e) { e.Cancel = UseWaitCursor; };
            EnableActions();
        }

        static void AddRow(TableLayoutPanel layout, Control item)
        {
            layout.Controls.Add(item, 0, layout.RowCount++);
            layout.SetColumnSpan(item, 2);
        }

        void EnableActions()
        {
            remove.Enabled = distros.SelectedIndex >= 0;
            install.Enabled = remove.Enabled && (installed.Checked || !String.IsNullOrWhiteSpace(archive.Text));
        }

        async Task Apply(bool uninstall)
        {
            string name = (string)distros.SelectedItem;
            if (uninstall && MessageBox.Show(this, "Remove the shortcut and Globe's managed copy in " + name +
                "?\n\nThis keeps your projects, chats and any separate Linux installation.", "Uninstall Globe ADE",
                MessageBoxButtons.OKCancel, MessageBoxIcon.Question, MessageBoxDefaultButton.Button2) != DialogResult.OK) return;
            try
            {
                var request = uninstall ? Request.Parse("uninstall", "--distro", name)
                    : installed.Checked ? Request.Parse("install", "--distro", name, "--installed")
                    : Request.Parse("install", "--distro", name, "--archive", archive.Text);
                UseWaitCursor = true;
                Controls[0].Enabled = false;
                Text = uninstall ? "Removing Globe ADE…" : "Setting up Globe ADE…";
                await Task.Run(() => launcher.Execute(request));
                UseWaitCursor = false;
                MessageBox.Show(this, Program.Result(request), "Globe ADE", MessageBoxButtons.OK, MessageBoxIcon.Information);
                Close();
            }
            catch (Exception error)
            {
                UseWaitCursor = false;
                Controls[0].Enabled = true;
                Text = "Set up Globe ADE";
                MessageBox.Show(this, error.Message, Text, MessageBoxButtons.OK, MessageBoxIcon.Error);
            }
        }
    }
}
