using System.Drawing;
using System.Windows.Forms;
using Globe.Native;
using Globe.Native.Local;

namespace Globe.Native.Desktop;

internal sealed class MainForm : Form
{
    static readonly Color PaperColor = Color.FromArgb(251, 253, 252);
    static readonly Color PanelColor = Color.FromArgb(240, 245, 243);
    static readonly Color InkColor = Color.FromArgb(24, 48, 50);
    static readonly Color MutedColor = Color.FromArgb(86, 106, 109);
    static readonly Color AccentColor = Color.FromArgb(0, 105, 91);
    static readonly Color DangerColor = Color.FromArgb(162, 60, 49);

    readonly ProfileStore profiles;
    readonly LaunchOptions initialOptions;
    readonly LocalEngine engine;

    readonly Panel topBar = new() { Dock = DockStyle.Top, Height = 44, BackColor = PanelColor, Visible = false, Padding = new Padding(10, 6, 10, 6) };
    readonly Label originBadge = new() { AutoSize = true, ForeColor = InkColor, TextAlign = ContentAlignment.MiddleLeft, Dock = DockStyle.Fill };
    readonly Label statusBanner = new() { AutoSize = true, ForeColor = MutedColor, TextAlign = ContentAlignment.MiddleRight, Padding = new Padding(8, 0, 10, 0) };
    readonly Button reloadButton = new() { Text = "&Reload", AutoSize = true, Margin = new Padding(4, 0, 0, 0) };
    readonly Button switchButton = new() { Text = "Switch &host", AutoSize = true, Margin = new Padding(4, 0, 0, 0) };
    readonly Button signOutButton = new() { Text = "&Sign out && clear", AutoSize = true, Margin = new Padding(4, 0, 0, 0) };

    readonly Panel contentHost = new() { Dock = DockStyle.Fill, BackColor = PaperColor };
    readonly Panel connectPanel = new() { Dock = DockStyle.Fill, BackColor = PaperColor, AutoScroll = true };
    readonly Panel webContainer = new() { Dock = DockStyle.Fill, BackColor = PaperColor, Visible = false };
    readonly Panel errorOverlay = new() { Dock = DockStyle.Fill, BackColor = PaperColor, Visible = false };

    readonly TextBox originBox = new() { Dock = DockStyle.Fill, PlaceholderText = "https://host:8443 or http://127.0.0.1:8790" };
    readonly Button connectButton = new() { Text = "&Connect", AutoSize = true, BackColor = AccentColor, ForeColor = Color.White, FlatStyle = FlatStyle.Flat };
    readonly Label connectMessage = new() { AutoSize = true, ForeColor = DangerColor, MaximumSize = new Size(520, 0), Margin = new Padding(0, 8, 0, 0) };
    readonly ListBox savedList = new() { Dock = DockStyle.Fill, Height = 120, IntegralHeight = false };
    readonly Button openSavedButton = new() { Text = "&Open selected", AutoSize = true };
    readonly Button forgetSavedButton = new() { Text = "&Forget host", AutoSize = true };
    readonly Button clearAllButton = new() { Text = "Clear &all profiles", AutoSize = true };

    readonly ListBox projectList = new() { Dock = DockStyle.Fill, Height = 96, IntegralHeight = false, AccessibleName = "Recent projects" };
    readonly Button openFolderButton = new() { Text = "Open fo&lder…", AutoSize = true, BackColor = AccentColor, ForeColor = Color.White, FlatStyle = FlatStyle.Flat };
    readonly Button openProjectButton = new() { Text = "Open pro&ject", AutoSize = true };
    readonly Button forgetProjectButton = new() { Text = "Forget projec&t", AutoSize = true };
    readonly Label localMessage = new() { AutoSize = true, ForeColor = DangerColor, MaximumSize = new Size(520, 0), Margin = new Padding(0, 8, 0, 0) };

    readonly Label errorTitle = new() { AutoSize = true, ForeColor = InkColor };
    readonly Label errorDetail = new() { AutoSize = true, ForeColor = MutedColor, MaximumSize = new Size(520, 0), Margin = new Padding(0, 8, 0, 14) };
    readonly Button retryButton = new() { Text = "&Retry", AutoSize = true, BackColor = AccentColor, ForeColor = Color.White, FlatStyle = FlatStyle.Flat };

    WebViewHost? activeHost;
    HostOrigin? activeOrigin;
    LocalWorkspaceView? localView;
    bool busy;
    bool closingStarted;
    bool agentsEnded;

    internal MainForm(LaunchOptions initialOptions, ProfileStore profiles, LocalEngine engine)
    {
        this.initialOptions = initialOptions;
        this.profiles = profiles;
        this.engine = engine;

        Text = WorkspacePolicy.FormatWindowTitle(null, null);
        StartPosition = FormStartPosition.CenterScreen;
        MinimumSize = new Size(640, 520);
        Size = new Size(1160, 780);
        Font = SystemFonts.MessageBoxFont;
        AutoScaleMode = AutoScaleMode.Font;
        BackColor = PaperColor;
        ForeColor = InkColor;

        try
        {
            Icon = Icon.ExtractAssociatedIcon(Application.ExecutablePath);
        }
        catch (Exception ex) when (ex is IOException or ArgumentException)
        {
        }

        BuildLayout();
        LoadSavedOrigins();
        LoadProjects();

        Shown += async (_, _) =>
        {
            if (initialOptions.Action == LaunchAction.OpenProject && initialOptions.Project is not null)
            {
                OpenLocalProject(initialOptions.Project.Root);
            }
            else if (initialOptions.Action == LaunchAction.ConnectOrigin && initialOptions.Origin is not null)
            {
                originBox.Text = initialOptions.Origin.Canonical;
                await ConnectAsync(initialOptions.Origin);
            }
            else if (!WebViewHost.IsRuntimeAvailable(out string? runtimeNote))
            {
                connectMessage.Text = runtimeNote ?? string.Empty;
            }
        };

        FormClosing += OnFormClosing;
    }

    /// <summary>
    /// Agents get to stop and their partial replies are saved before the window
    /// closes. The first close waits for that, then closes again.
    /// </summary>
    async void OnFormClosing(object? sender, FormClosingEventArgs e)
    {
        if (agentsEnded || engine.OpenThreads.Count == 0)
        {
            DisposeActiveHost();
            return;
        }
        e.Cancel = true;
        if (closingStarted) return;
        closingStarted = true;
        Enabled = false;
        Text = "Stopping agents… · Globe ADE";
        try
        {
            await engine.ShutdownAsync();
        }
        finally
        {
            agentsEnded = true;
            Close();
        }
    }

    void BuildLayout()
    {
        var barLayout = new TableLayoutPanel
        {
            Dock = DockStyle.Fill,
            ColumnCount = 5,
            RowCount = 1
        };
        barLayout.ColumnStyles.Add(new ColumnStyle(SizeType.Percent, 55));
        barLayout.ColumnStyles.Add(new ColumnStyle(SizeType.Percent, 45));
        barLayout.ColumnStyles.Add(new ColumnStyle(SizeType.AutoSize));
        barLayout.ColumnStyles.Add(new ColumnStyle(SizeType.AutoSize));
        barLayout.ColumnStyles.Add(new ColumnStyle(SizeType.AutoSize));

        originBadge.Font = new Font(Font, FontStyle.Bold);
        barLayout.Controls.Add(originBadge, 0, 0);
        barLayout.Controls.Add(statusBanner, 1, 0);
        barLayout.Controls.Add(reloadButton, 2, 0);
        barLayout.Controls.Add(switchButton, 3, 0);
        barLayout.Controls.Add(signOutButton, 4, 0);
        topBar.Controls.Add(barLayout);

        BuildConnectView();
        BuildErrorOverlay();

        contentHost.Controls.Add(webContainer);
        contentHost.Controls.Add(errorOverlay);
        contentHost.Controls.Add(connectPanel);

        Controls.Add(contentHost);
        Controls.Add(topBar);

        connectButton.Click += async (_, _) => await ConnectFromInputAsync();
        openSavedButton.Click += async (_, _) => await ConnectFromSavedListAsync();
        savedList.DoubleClick += async (_, _) => await ConnectFromSavedListAsync();
        savedList.SelectedIndexChanged += (_, _) => UpdateConnectButtons();
        openFolderButton.Click += (_, _) => ChooseLocalFolder();
        openProjectButton.Click += (_, _) => OpenSelectedProject();
        projectList.DoubleClick += (_, _) => OpenSelectedProject();
        projectList.SelectedIndexChanged += (_, _) => UpdateConnectButtons();
        forgetProjectButton.Click += (_, _) => ForgetSelectedProject();
        forgetSavedButton.Click += async (_, _) => await ForgetSelectedOriginAsync();
        clearAllButton.Click += async (_, _) => await ClearAllProfilesAsync();

        reloadButton.Click += (_, _) =>
        {
            if (activeHost is null) return;
            statusBanner.Text = string.Empty;
            errorOverlay.Visible = false;
            webContainer.Visible = true;
            activeHost.NavigateHome();
        };
        switchButton.Click += (_, _) => DisconnectToConnectView(null, isError: false);
        signOutButton.Click += async (_, _) => await SignOutAndClearAsync();
        retryButton.Click += async (_, _) =>
        {
            if (activeOrigin is not null)
            {
                await ConnectAsync(activeOrigin);
            }
        };
    }

    void BuildConnectView()
    {
        var outer = new TableLayoutPanel
        {
            Dock = DockStyle.Fill,
            ColumnCount = 3,
            RowCount = 3
        };
        outer.ColumnStyles.Add(new ColumnStyle(SizeType.Percent, 50));
        outer.ColumnStyles.Add(new ColumnStyle(SizeType.AutoSize));
        outer.ColumnStyles.Add(new ColumnStyle(SizeType.Percent, 50));
        outer.RowStyles.Add(new RowStyle(SizeType.Percent, 35));
        outer.RowStyles.Add(new RowStyle(SizeType.AutoSize));
        outer.RowStyles.Add(new RowStyle(SizeType.Percent, 65));

        var card = new TableLayoutPanel
        {
            AutoSize = true,
            AutoSizeMode = AutoSizeMode.GrowAndShrink,
            MinimumSize = new Size(520, 0),
            MaximumSize = new Size(580, 0),
            Padding = new Padding(24),
            BackColor = PanelColor,
            ColumnCount = 2
        };
        card.ColumnStyles.Add(new ColumnStyle(SizeType.Percent, 100));
        card.ColumnStyles.Add(new ColumnStyle(SizeType.AutoSize));

        var heading = new Label
        {
            Text = "Globe ADE",
            AutoSize = true,
            ForeColor = InkColor,
            Font = new Font(Font.FontFamily, Font.Size * 1.45f, FontStyle.Bold),
            Margin = new Padding(0, 0, 0, 6)
        };
        AddFullRow(card, heading);

        var localHeading = new Label
        {
            Text = "On this PC",
            AutoSize = true,
            ForeColor = InkColor,
            Font = new Font(Font, FontStyle.Bold),
            Margin = new Padding(0, 4, 0, 4)
        };
        AddFullRow(card, localHeading);
        var localNote = new Label
        {
            Text = "Open a project folder and run the Claude Code or Codex CLI installed on this PC. " +
                   "No WSL and no Globe host are needed.",
            AutoSize = true,
            ForeColor = MutedColor,
            MaximumSize = new Size(520, 0),
            Margin = new Padding(0, 0, 0, 8)
        };
        AddFullRow(card, localNote);
        AddFullRow(card, projectList);
        var localActions = new FlowLayoutPanel
        {
            AutoSize = true,
            FlowDirection = FlowDirection.LeftToRight,
            WrapContents = true,
            Margin = new Padding(0, 8, 0, 0)
        };
        openFolderButton.FlatAppearance.BorderSize = 0;
        localActions.Controls.Add(openFolderButton);
        localActions.Controls.Add(openProjectButton);
        localActions.Controls.Add(forgetProjectButton);
        AddFullRow(card, localActions);
        AddFullRow(card, localMessage);

        var remoteHeading = new Label
        {
            Text = "On a Globe host",
            AutoSize = true,
            ForeColor = InkColor,
            Font = new Font(Font, FontStyle.Bold),
            Margin = new Padding(0, 18, 0, 4)
        };
        AddFullRow(card, remoteHeading);

        var subtitle = new Label
        {
            Text = "Connect to a private globe --web-dist server over HTTPS or loopback. " +
                   "After connecting, paste your one-time pairing link into Globe's masked pairing field.",
            AutoSize = true,
            ForeColor = MutedColor,
            MaximumSize = new Size(520, 0),
            Margin = new Padding(0, 0, 0, 14)
        };
        AddFullRow(card, subtitle);

        var label = new Label
        {
            Text = "Server origin",
            AutoSize = true,
            ForeColor = InkColor,
            Margin = new Padding(0, 0, 0, 4)
        };
        AddFullRow(card, label);

        int inputRow = card.RowCount++;
        connectButton.FlatAppearance.BorderSize = 0;
        connectButton.Margin = new Padding(8, 0, 0, 0);
        card.Controls.Add(originBox, 0, inputRow);
        card.Controls.Add(connectButton, 1, inputRow);

        AddFullRow(card, connectMessage);

        var savedLabel = new Label
        {
            Text = "Recent servers (isolated profiles)",
            AutoSize = true,
            ForeColor = InkColor,
            Margin = new Padding(0, 18, 0, 4)
        };
        AddFullRow(card, savedLabel);
        AddFullRow(card, savedList);

        var savedActions = new FlowLayoutPanel
        {
            AutoSize = true,
            FlowDirection = FlowDirection.LeftToRight,
            WrapContents = true,
            Margin = new Padding(0, 8, 0, 0)
        };
        savedActions.Controls.Add(openSavedButton);
        savedActions.Controls.Add(forgetSavedButton);
        savedActions.Controls.Add(clearAllButton);
        AddFullRow(card, savedActions);

        outer.Controls.Add(card, 1, 1);
        connectPanel.Controls.Add(outer);
        AcceptButton = connectButton;
    }

    void BuildErrorOverlay()
    {
        var layout = new TableLayoutPanel
        {
            Dock = DockStyle.Fill,
            ColumnCount = 3,
            RowCount = 3
        };
        layout.ColumnStyles.Add(new ColumnStyle(SizeType.Percent, 50));
        layout.ColumnStyles.Add(new ColumnStyle(SizeType.AutoSize));
        layout.ColumnStyles.Add(new ColumnStyle(SizeType.Percent, 50));
        layout.RowStyles.Add(new RowStyle(SizeType.Percent, 40));
        layout.RowStyles.Add(new RowStyle(SizeType.AutoSize));
        layout.RowStyles.Add(new RowStyle(SizeType.Percent, 60));

        var box = new FlowLayoutPanel
        {
            FlowDirection = FlowDirection.TopDown,
            AutoSize = true,
            Padding = new Padding(24),
            BackColor = PanelColor
        };
        errorTitle.Font = new Font(Font.FontFamily, Font.Size * 1.15f, FontStyle.Bold);
        retryButton.FlatAppearance.BorderSize = 0;

        box.Controls.Add(errorTitle);
        box.Controls.Add(errorDetail);
        box.Controls.Add(retryButton);
        layout.Controls.Add(box, 1, 1);
        errorOverlay.Controls.Add(layout);
    }

    static void AddFullRow(TableLayoutPanel panel, Control control)
    {
        int row = panel.RowCount++;
        panel.Controls.Add(control, 0, row);
        panel.SetColumnSpan(control, 2);
    }

    void LoadSavedOrigins()
    {
        HostOrigin? previous = savedList.SelectedItem as HostOrigin;
        CatalogReadResult catalog = profiles.ReadOrigins();
        savedList.BeginUpdate();
        savedList.Items.Clear();
        int selected = -1;
        foreach (HostOrigin origin in catalog.Origins)
        {
            int index = savedList.Items.Add(origin);
            if (previous is not null && origin.Equals(previous)) selected = index;
        }
        if (selected < 0 && savedList.Items.Count > 0) selected = 0;
        if (selected >= 0) savedList.SelectedIndex = selected;
        savedList.EndUpdate();
        if (!string.IsNullOrEmpty(catalog.Warning))
        {
            connectMessage.ForeColor = MutedColor;
            connectMessage.Text = catalog.Warning;
        }
        UpdateConnectButtons();
    }

    void LoadProjects()
    {
        LocalProject? previous = projectList.SelectedItem as LocalProject;
        ProjectList list = engine.Store.ReadProjects();
        projectList.BeginUpdate();
        projectList.Items.Clear();
        int selected = -1;
        foreach (LocalProject project in list.Projects)
        {
            int index = projectList.Items.Add(project);
            if (previous is not null && project.Equals(previous)) selected = index;
        }
        if (selected < 0 && projectList.Items.Count > 0) selected = 0;
        if (selected >= 0) projectList.SelectedIndex = selected;
        projectList.EndUpdate();
        if (!string.IsNullOrEmpty(list.Warning))
        {
            localMessage.ForeColor = MutedColor;
            localMessage.Text = list.Warning;
        }
        UpdateConnectButtons();
    }

    void ChooseLocalFolder()
    {
        if (busy) return;
        using var dialog = new FolderBrowserDialog
        {
            Description = "Choose the project folder for Claude Code or Codex",
            UseDescriptionForTitle = true,
            ShowNewFolderButton = false
        };
        if (projectList.SelectedItem is LocalProject recent) dialog.InitialDirectory = recent.Root;
        if (dialog.ShowDialog(this) != DialogResult.OK) return;
        OpenLocalProject(dialog.SelectedPath);
    }

    void OpenSelectedProject()
    {
        if (busy || projectList.SelectedItem is not LocalProject project) return;
        OpenLocalProject(project.Root);
    }

    void ForgetSelectedProject()
    {
        if (busy || projectList.SelectedItem is not LocalProject project) return;
        if (!engine.Store.TryAcquire(out string ownershipError))
        {
            localMessage.ForeColor = DangerColor;
            localMessage.Text = ownershipError;
            return;
        }
        try
        {
            engine.Store.ForgetProject(project);
            localMessage.ForeColor = MutedColor;
            localMessage.Text = $"Removed {project.Name} from the list. Its saved threads stay on this PC.";
        }
        catch (Exception ex) when (ex is IOException or UnauthorizedAccessException)
        {
            localMessage.ForeColor = DangerColor;
            localMessage.Text = ex.Message;
        }
        LoadProjects();
    }

    void OpenLocalProject(string folder)
    {
        if (!engine.Store.TryAcquire(out string ownershipError))
        {
            localMessage.ForeColor = DangerColor;
            localMessage.Text = ownershipError;
            return;
        }
        LocalProject? project;
        string error;
        try
        {
            if (!engine.TryAddProject(folder, out project, out error) || project is null)
            {
                localMessage.ForeColor = DangerColor;
                localMessage.Text = error;
                return;
            }
        }
        catch (Exception ex) when (ex is IOException or UnauthorizedAccessException)
        {
            localMessage.ForeColor = DangerColor;
            localMessage.Text = ex.Message;
            return;
        }

        DisposeActiveHost();
        activeOrigin = null;
        localMessage.Text = string.Empty;
        var view = new LocalWorkspaceView(engine, project);
        view.ProjectClosed += (_, _) => CloseLocalProject();
        localView = view;
        contentHost.Controls.Add(view);
        view.BringToFront();
        topBar.Visible = false;
        connectPanel.Visible = false;
        webContainer.Visible = false;
        errorOverlay.Visible = false;
        AcceptButton = null;
        Text = $"{project.Name} · Globe ADE";
    }

    void CloseLocalProject()
    {
        LocalWorkspaceView? view = localView;
        localView = null;
        if (view is not null)
        {
            contentHost.Controls.Remove(view);
            view.Dispose();
        }
        DisconnectToConnectView(null, isError: false);
        LoadProjects();
    }

    void UpdateConnectButtons()
    {
        bool hasProject = projectList.SelectedItem is LocalProject;
        openFolderButton.Enabled = !busy;
        openProjectButton.Enabled = !busy && hasProject;
        forgetProjectButton.Enabled = !busy && hasProject;
        bool hasSelection = savedList.SelectedItem is HostOrigin;
        openSavedButton.Enabled = !busy && hasSelection;
        forgetSavedButton.Enabled = !busy && hasSelection;
        clearAllButton.Enabled = !busy && savedList.Items.Count > 0;
        connectButton.Enabled = !busy;
        originBox.Enabled = !busy;
    }

    async Task ConnectFromInputAsync()
    {
        if (busy) return;
        if (!HostOrigin.TryParse(originBox.Text, out HostOrigin? origin, out string error) || origin is null)
        {
            connectMessage.ForeColor = DangerColor;
            connectMessage.Text = error;
            originBox.Focus();
            return;
        }
        await ConnectAsync(origin);
    }

    async Task ConnectFromSavedListAsync()
    {
        if (busy || savedList.SelectedItem is not HostOrigin origin) return;
        originBox.Text = origin.Canonical;
        await ConnectAsync(origin);
    }

    async Task ConnectAsync(HostOrigin origin)
    {
        if (busy) return;
        busy = true;
        UpdateConnectButtons();
        connectMessage.Text = string.Empty;

        if (!WebViewHost.IsRuntimeAvailable(out string? runtimeError))
        {
            busy = false;
            UpdateConnectButtons();
            connectMessage.ForeColor = DangerColor;
            connectMessage.Text = runtimeError ?? "WebView2 Evergreen Runtime is required.";
            return;
        }

        DisposeActiveHost();
        activeOrigin = origin;
        profiles.RecordOrigin(origin);
        LoadSavedOrigins();

        string profileDir = profiles.EnsureProfileDirectory(origin);
        originBadge.Text = origin.IsLoopback ? $"Loopback: {origin.Canonical}" : origin.Canonical;
        statusBanner.Text = "Connecting…";
        Text = WorkspacePolicy.FormatWindowTitle(origin, null);

        topBar.Visible = true;
        connectPanel.Visible = false;
        errorOverlay.Visible = false;
        webContainer.Visible = true;
        AcceptButton = null;

        var host = new WebViewHost(
            origin,
            WebViewHardeningSpec.Default,
            title => RunOnUi(() => Text = title),
            reason => RunOnUi(() => statusBanner.Text = reason),
            detail => RunOnUi(() => ShowWorkspaceError("Connection interrupted", detail)),
            () => RunOnUi(() =>
            {
                statusBanner.Text = string.Empty;
                errorOverlay.Visible = false;
                webContainer.Visible = true;
            }));
        activeHost = host;

        try
        {
            await host.InitializeAsync(webContainer, profileDir);
        }
        catch (Exception ex) when (ex is not OutOfMemoryException)
        {
            ShowWorkspaceError(
                "Could not start workspace view",
                WorkspacePolicy.RedactSensitiveText(ex.Message));
        }
        finally
        {
            busy = false;
            UpdateConnectButtons();
        }
    }

    void ShowWorkspaceError(string title, string detail)
    {
        errorTitle.Text = title;
        errorDetail.Text = detail;
        statusBanner.Text = string.Empty;
        webContainer.Visible = false;
        errorOverlay.Visible = true;
    }

    async Task SignOutAndClearAsync()
    {
        if (busy || activeOrigin is null) return;
        HostOrigin origin = activeOrigin;

        DialogResult confirm = MessageBox.Show(
            this,
            $"Sign out and clear cookies, cache, and local session data for {origin.Canonical}?",
            "Sign out & clear",
            MessageBoxButtons.YesNo,
            MessageBoxIcon.Question,
            MessageBoxDefaultButton.Button2);
        if (confirm != DialogResult.Yes) return;

        busy = true;
        SetWorkspaceButtonsEnabled(false);
        statusBanner.Text = "Clearing session…";

        try
        {
            if (activeHost is not null)
            {
                await activeHost.ClearSessionAsync();
                activeHost = null;
            }
            bool deleted = await Task.Run(() => profiles.ClearProfileDirectory(origin));
            string message = deleted
                ? $"Signed out and cleared session data for {origin.Canonical}."
                : $"Signed out of {origin.Canonical}. Some cached profile files could not be removed while in use.";
            DisconnectToConnectView(message, isError: !deleted);
        }
        finally
        {
            busy = false;
            SetWorkspaceButtonsEnabled(true);
            UpdateConnectButtons();
        }
    }

    async Task ForgetSelectedOriginAsync()
    {
        if (busy || savedList.SelectedItem is not HostOrigin origin) return;
        busy = true;
        UpdateConnectButtons();
        try
        {
            bool deleted = await Task.Run(() =>
            {
                bool ok = profiles.ClearProfileDirectory(origin);
                profiles.RemoveOriginFromCatalog(origin);
                return ok;
            });
            LoadSavedOrigins();
            connectMessage.ForeColor = deleted ? MutedColor : DangerColor;
            connectMessage.Text = deleted
                ? $"Cleared profile data for {origin.Canonical}."
                : $"Removed {origin.Canonical} from list, though some profile files remained locked.";
        }
        finally
        {
            busy = false;
            UpdateConnectButtons();
        }
    }

    async Task ClearAllProfilesAsync()
    {
        if (busy) return;
        DialogResult confirm = MessageBox.Show(
            this,
            "Clear all saved servers and local WebView2 profiles for Globe ADE?",
            "Clear all profiles",
            MessageBoxButtons.YesNo,
            MessageBoxIcon.Question,
            MessageBoxDefaultButton.Button2);
        if (confirm != DialogResult.Yes) return;

        busy = true;
        UpdateConnectButtons();
        try
        {
            bool deleted = await Task.Run(() => profiles.ClearAllProfiles());
            LoadSavedOrigins();
            connectMessage.ForeColor = deleted ? MutedColor : DangerColor;
            connectMessage.Text = deleted
                ? "Cleared all local Globe profiles."
                : "Cleared server list; some profile files remained locked.";
        }
        finally
        {
            busy = false;
            UpdateConnectButtons();
        }
    }

    void DisconnectToConnectView(string? message, bool isError)
    {
        DisposeActiveHost();
        activeOrigin = null;
        Text = WorkspacePolicy.FormatWindowTitle(null, null);
        statusBanner.Text = string.Empty;
        topBar.Visible = false;
        webContainer.Visible = false;
        errorOverlay.Visible = false;
        connectPanel.Visible = true;
        AcceptButton = connectButton;

        if (!string.IsNullOrEmpty(message))
        {
            connectMessage.ForeColor = isError ? DangerColor : MutedColor;
            connectMessage.Text = message;
        }
        LoadSavedOrigins();
        originBox.Focus();
    }

    void SetWorkspaceButtonsEnabled(bool enabled)
    {
        reloadButton.Enabled = enabled;
        switchButton.Enabled = enabled;
        signOutButton.Enabled = enabled;
    }

    void RunOnUi(Action action)
    {
        if (!IsDisposed && IsHandleCreated)
        {
            BeginInvoke(action);
        }
    }

    void DisposeActiveHost()
    {
        WebViewHost? host = activeHost;
        activeHost = null;
        host?.Dispose();
    }
}
