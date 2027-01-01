using System.Diagnostics;
using System.Drawing;
using System.Text;
using System.Windows.Forms;
using Globe.Native.Local;

namespace Globe.Native.Desktop;

/// <summary>
/// A local project on this PC: its threads, the open thread's transcript, the
/// request the agent waits on, and the composer. It redraws at most once per
/// frame, appends only what is new, and redraws the thread list only when a
/// thread's title or status changes.
/// </summary>
internal sealed class LocalWorkspaceView : UserControl
{
    static readonly Color PaperColor = Color.FromArgb(251, 253, 252);
    static readonly Color PanelColor = Color.FromArgb(240, 245, 243);
    static readonly Color InkColor = Color.FromArgb(24, 48, 50);
    static readonly Color MutedColor = Color.FromArgb(86, 106, 109);
    static readonly Color AccentColor = Color.FromArgb(0, 105, 91);
    static readonly Color DangerColor = Color.FromArgb(162, 60, 49);
    static readonly Color AskColor = Color.FromArgb(255, 246, 228);

    readonly LocalEngine engine;
    readonly LocalProject project;
    readonly System.Windows.Forms.Timer frame = new() { Interval = 33 };

    readonly ComboBox providerBox = new() { DropDownStyle = ComboBoxStyle.DropDownList, Dock = DockStyle.Fill, AccessibleName = "Provider" };
    readonly ComboBox accessBox = new() { DropDownStyle = ComboBoxStyle.DropDownList, Dock = DockStyle.Fill, AccessibleName = "Access" };
    readonly TextBox modelBox = new() { Dock = DockStyle.Fill, PlaceholderText = "Model, or empty for the CLI's own choice", AccessibleName = "Model" };
    readonly Label providerStatus = new() { AutoSize = true, ForeColor = MutedColor, MaximumSize = new Size(270, 0), Margin = new Padding(0, 4, 0, 6) };
    readonly Button newThreadButton = new() { Text = "&New thread", AutoSize = true, BackColor = AccentColor, ForeColor = Color.White, FlatStyle = FlatStyle.Flat };
    readonly Button locateButton = new() { Text = "&Locate…", AutoSize = true };
    readonly Button usePathButton = new() { Text = "Use &PATH", AutoSize = true };
    readonly ListBox threadList = new() { Dock = DockStyle.Fill, IntegralHeight = false, DrawMode = DrawMode.OwnerDrawFixed, AccessibleName = "Threads" };
    readonly Button closeProjectButton = new() { Text = "Close pro&ject", AutoSize = true };

    readonly Label threadTitle = new() { AutoSize = true, ForeColor = InkColor, Margin = new Padding(0, 0, 0, 2) };
    readonly Label threadFacts = new() { AutoSize = true, ForeColor = MutedColor, Margin = new Padding(0, 0, 0, 8) };
    readonly TextBox transcript = new()
    {
        Multiline = true,
        ReadOnly = true,
        ScrollBars = ScrollBars.Vertical,
        WordWrap = true,
        Dock = DockStyle.Fill,
        BorderStyle = BorderStyle.None,
        BackColor = PaperColor,
        ForeColor = InkColor,
        AccessibleName = "Transcript",
        MaxLength = int.MaxValue
    };
    readonly Label emptyState = new()
    {
        Dock = DockStyle.Fill,
        TextAlign = ContentAlignment.MiddleCenter,
        ForeColor = MutedColor,
        Text = "Choose a provider and access, then select New thread.\r\n" +
               "Supervised threads ask you before every command or file change.\r\n" +
               "Read-only threads can look around but every request to act is denied."
    };
    readonly Panel approvalPanel = new() { Dock = DockStyle.Fill, BackColor = AskColor, Padding = new Padding(12, 8, 12, 8), Visible = false, AutoSize = true };
    readonly Label approvalTitle = new() { AutoSize = true, ForeColor = InkColor };
    readonly TextBox approvalDetail = new() { Multiline = true, ReadOnly = true, ScrollBars = ScrollBars.Vertical, Height = 86, Dock = DockStyle.Fill, BackColor = AskColor, BorderStyle = BorderStyle.None, AccessibleName = "Request details" };
    readonly ApprovalButton allowButton;
    readonly ApprovalButton denyButton;
    readonly TextBox composer = new() { Multiline = true, AcceptsReturn = true, ScrollBars = ScrollBars.Vertical, Dock = DockStyle.Fill, Height = 84, AccessibleName = "Prompt", PlaceholderText = "Write a prompt. Ctrl+Enter sends." };
    readonly Button sendButton = new() { Text = "S&end", AutoSize = true, BackColor = AccentColor, ForeColor = Color.White, FlatStyle = FlatStyle.Flat, Dock = DockStyle.Top };
    readonly Button stopButton = new() { Text = "S&top", AutoSize = true, Dock = DockStyle.Top };
    readonly Label composerNote = new() { AutoSize = true, ForeColor = DangerColor, Margin = new Padding(0, 4, 0, 0) };

    readonly Dictionary<string, string> drawnSummaries = new(StringComparer.Ordinal);
    LocalThread? current;
    long drawnVersion = -1;
    int drawnEntries;
    string drawnLive = string.Empty;
    int liveStart = -1;
    readonly long clockStart = Stopwatch.GetTimestamp();
    readonly ApprovalGesture approvalGesture = new();
    string? stoppedApprovalKey;
    bool answerSent;
    bool sending;

    internal LocalWorkspaceView(LocalEngine engine, LocalProject project)
    {
        this.engine = engine;
        this.project = project;
        Dock = DockStyle.Fill;
        BackColor = PaperColor;
        ForeColor = InkColor;

        allowButton = new ApprovalButton(() => approvalGesture.KeyDown(allow: true), approvalGesture.KeyRepeat)
        {
            Text = "&Allow once",
            AutoSize = true,
            BackColor = AccentColor,
            ForeColor = Color.White,
            FlatStyle = FlatStyle.Flat,
            AccessibleName = "Allow once"
        };
        denyButton = new ApprovalButton(() => approvalGesture.KeyDown(allow: false), approvalGesture.KeyRepeat)
        {
            Text = "&Deny",
            AutoSize = true,
            AccessibleName = "Deny"
        };

        providerBox.Items.AddRange(new object[] { LocalNames.Provider(ProviderKind.Claude), LocalNames.Provider(ProviderKind.Codex) });
        providerBox.SelectedIndex = 0;
        accessBox.Items.AddRange(new object[] { "Supervised: asks before each action", "Read-only: denies every action" });
        accessBox.SelectedIndex = 0;

        UpdateThreadRowHeight();
        threadList.DrawItem += DrawThreadItem;
        threadList.FontChanged += (_, _) => UpdateThreadRowHeight();

        BuildLayout();

        providerBox.SelectedIndexChanged += (_, _) => ShowProviderStatus();
        newThreadButton.Click += (_, _) => CreateThread();
        locateButton.Click += (_, _) => LocateProvider();
        usePathButton.Click += (_, _) =>
        {
            engine.Store.WriteProviderPath(SelectedProvider, null);
            ShowProviderStatus();
        };
        threadList.SelectedIndexChanged += (_, _) => OpenSelectedThread();
        closeProjectButton.Click += async (_, _) => await CloseProjectAsync();
        sendButton.Click += async (_, _) => await SendAsync();
        stopButton.Click += (_, _) =>
        {
            if (current is null) return;
            stoppedApprovalKey = approvalGesture.ShownKey;
            allowButton.Enabled = denyButton.Enabled = false;
            current.Stop();
        };
        composer.KeyDown += async (_, e) =>
        {
            if (e.Control && e.KeyCode == Keys.Enter)
            {
                e.SuppressKeyPress = true;
                await SendAsync();
            }
        };
        // A press answers only the request that was on screen when it started,
        // after the settle window, and never from a repeated key.
        allowButton.MouseDown += (_, e) =>
        {
            if (e.Button == MouseButtons.Left) approvalGesture.PointerDown(allow: true);
        };
        denyButton.MouseDown += (_, e) =>
        {
            if (e.Button == MouseButtons.Left) approvalGesture.PointerDown(allow: false);
        };
        allowButton.MouseUp += (_, e) =>
        {
            if (e.Button == MouseButtons.Left && !allowButton.ClientRectangle.Contains(e.Location)) approvalGesture.CancelPointer();
        };
        denyButton.MouseUp += (_, e) =>
        {
            if (e.Button == MouseButtons.Left && !denyButton.ClientRectangle.Contains(e.Location)) approvalGesture.CancelPointer();
        };
        allowButton.Leave += (_, _) => approvalGesture.CancelKey();
        denyButton.Leave += (_, _) => approvalGesture.CancelKey();
        allowButton.Click += (_, _) => AnswerShown(allow: true);
        denyButton.Click += (_, _) => AnswerShown(allow: false);
        frame.Tick += (_, _) => DrawFrame();

        ShowProviderStatus();
        LoadThreads(selectId: null);
        ShowThread(null);
        frame.Start();
    }

    /// <summary>Raised after the project's agents have ended and the view can go.</summary>
    internal event EventHandler? ProjectClosed;

    internal LocalProject Project => project;

    ProviderKind SelectedProvider => providerBox.SelectedIndex == 1 ? ProviderKind.Codex : ProviderKind.Claude;

    AccessMode SelectedAccess => accessBox.SelectedIndex == 1 ? AccessMode.ReadOnly : AccessMode.Supervised;

    protected override void OnDpiChangedAfterParent(EventArgs e)
    {
        base.OnDpiChangedAfterParent(e);
        UpdateThreadRowHeight();
    }

    protected override void Dispose(bool disposing)
    {
        if (disposing)
        {
            frame.Stop();
            frame.Dispose();
        }
        base.Dispose(disposing);
    }

    void BuildLayout()
    {
        var split = new TableLayoutPanel { Dock = DockStyle.Fill, ColumnCount = 2, RowCount = 1 };
        split.ColumnStyles.Add(new ColumnStyle(SizeType.Absolute, 300));
        split.ColumnStyles.Add(new ColumnStyle(SizeType.Percent, 100));
        split.Controls.Add(BuildSidebar(), 0, 0);
        split.Controls.Add(BuildMain(), 1, 0);
        Controls.Add(split);
    }

    Control BuildSidebar()
    {
        var side = new TableLayoutPanel
        {
            Dock = DockStyle.Fill,
            BackColor = PanelColor,
            Padding = new Padding(12),
            ColumnCount = 1
        };
        side.ColumnStyles.Add(new ColumnStyle(SizeType.Percent, 100));

        var name = new Label
        {
            Text = project.Name,
            AutoSize = true,
            ForeColor = InkColor,
            Font = new Font(Font.FontFamily, Font.Size * 1.25f, FontStyle.Bold),
            MaximumSize = new Size(270, 0)
        };
        var path = new Label { Text = project.Root, AutoSize = true, ForeColor = MutedColor, MaximumSize = new Size(270, 0), Margin = new Padding(0, 2, 0, 12) };
        AddRow(side, name);
        AddRow(side, path);
        AddRow(side, new Label { Text = "Provider", AutoSize = true, ForeColor = InkColor });
        AddRow(side, providerBox);
        AddRow(side, new Label { Text = "Access", AutoSize = true, ForeColor = InkColor, Margin = new Padding(0, 6, 0, 0) });
        AddRow(side, accessBox);
        AddRow(side, new Label { Text = "Model", AutoSize = true, ForeColor = InkColor, Margin = new Padding(0, 6, 0, 0) });
        AddRow(side, modelBox);
        AddRow(side, providerStatus);

        var actions = new FlowLayoutPanel { AutoSize = true, WrapContents = true, Margin = new Padding(0, 0, 0, 12) };
        newThreadButton.FlatAppearance.BorderSize = 0;
        actions.Controls.Add(newThreadButton);
        actions.Controls.Add(locateButton);
        actions.Controls.Add(usePathButton);
        AddRow(side, actions);

        AddRow(side, new Label { Text = "Threads", AutoSize = true, ForeColor = InkColor });
        int listRow = side.RowCount++;
        side.RowStyles.Add(new RowStyle(SizeType.Percent, 100));
        side.Controls.Add(threadList, 0, listRow);
        closeProjectButton.Margin = new Padding(0, 8, 0, 0);
        AddRow(side, closeProjectButton);
        return side;
    }

    Control BuildMain()
    {
        var main = new TableLayoutPanel { Dock = DockStyle.Fill, Padding = new Padding(16, 12, 16, 12), ColumnCount = 1, RowCount = 5 };
        main.ColumnStyles.Add(new ColumnStyle(SizeType.Percent, 100));
        main.RowStyles.Add(new RowStyle(SizeType.AutoSize));
        main.RowStyles.Add(new RowStyle(SizeType.AutoSize));
        main.RowStyles.Add(new RowStyle(SizeType.Percent, 100));
        main.RowStyles.Add(new RowStyle(SizeType.AutoSize));
        main.RowStyles.Add(new RowStyle(SizeType.AutoSize));

        threadTitle.Font = new Font(Font.FontFamily, Font.Size * 1.2f, FontStyle.Bold);
        main.Controls.Add(threadTitle, 0, 0);
        main.Controls.Add(threadFacts, 0, 1);

        var body = new Panel { Dock = DockStyle.Fill };
        body.Controls.Add(transcript);
        body.Controls.Add(emptyState);
        main.Controls.Add(body, 0, 2);

        var ask = new TableLayoutPanel { Dock = DockStyle.Fill, ColumnCount = 1, AutoSize = true, BackColor = AskColor };
        approvalTitle.Font = new Font(Font, FontStyle.Bold);
        AddRow(ask, approvalTitle);
        AddRow(ask, approvalDetail);
        var answers = new FlowLayoutPanel { AutoSize = true };
        allowButton.FlatAppearance.BorderSize = 0;
        answers.Controls.Add(allowButton);
        answers.Controls.Add(denyButton);
        AddRow(ask, answers);
        approvalPanel.Controls.Add(ask);
        main.Controls.Add(approvalPanel, 0, 3);

        var compose = new TableLayoutPanel { Dock = DockStyle.Fill, ColumnCount = 2, RowCount = 2, AutoSize = true, Margin = new Padding(0, 8, 0, 0) };
        compose.ColumnStyles.Add(new ColumnStyle(SizeType.Percent, 100));
        compose.ColumnStyles.Add(new ColumnStyle(SizeType.AutoSize));
        var buttons = new Panel { Width = 96, Height = 84, Dock = DockStyle.Fill };
        sendButton.FlatAppearance.BorderSize = 0;
        buttons.Controls.Add(stopButton);
        buttons.Controls.Add(sendButton);
        compose.Controls.Add(composer, 0, 0);
        compose.Controls.Add(buttons, 1, 0);
        compose.Controls.Add(composerNote, 0, 1);
        compose.SetColumnSpan(composerNote, 2);
        main.Controls.Add(compose, 0, 4);
        return main;
    }

    static void AddRow(TableLayoutPanel panel, Control control)
    {
        int row = panel.RowCount++;
        panel.RowStyles.Add(new RowStyle(SizeType.AutoSize));
        panel.Controls.Add(control, 0, row);
    }

    void ShowProviderStatus()
    {
        ProviderKind kind = SelectedProvider;
        ProviderResolution resolution = engine.Resolve(kind, project);
        providerStatus.ForeColor = resolution.Found ? MutedColor : DangerColor;
        providerStatus.Text = resolution.Message;
        usePathButton.Visible = engine.Store.ReadProviderPath(kind) is not null;
    }

    void LocateProvider()
    {
        ProviderKind kind = SelectedProvider;
        using var dialog = new OpenFileDialog
        {
            Title = $"Locate {LocalNames.Provider(kind)}",
            Filter = "Programs (*.exe)|*.exe",
            FileName = ProviderLocator.ExecutableName(kind) + ".exe",
            CheckFileExists = true,
            DereferenceLinks = true
        };
        if (dialog.ShowDialog(this) != DialogResult.OK) return;
        if (!ProviderLocator.TryExplicit(dialog.FileName, out _, out string error))
        {
            providerStatus.ForeColor = DangerColor;
            providerStatus.Text = error;
            return;
        }
        engine.Store.WriteProviderPath(kind, dialog.FileName);
        ShowProviderStatus();
    }

    void CreateThread()
    {
        try
        {
            ThreadRecord record = engine.CreateThread(project, SelectedProvider, SelectedAccess, modelBox.Text);
            LoadThreads(record.Id);
            composer.Focus();
        }
        catch (Exception ex) when (ex is ArgumentException or IOException or UnauthorizedAccessException)
        {
            providerStatus.ForeColor = DangerColor;
            providerStatus.Text = ex.Message;
        }
    }

    void LoadThreads(string? selectId)
    {
        ThreadList list = engine.Store.ListThreads(project);
        threadList.BeginUpdate();
        threadList.Items.Clear();
        foreach (ThreadRecord record in list.Threads)
        {
            threadList.Items.Add(new ThreadItem(record, engine.OpenThreads.FirstOrDefault(t => t.Id == record.Id)));
        }
        threadList.EndUpdate();
        drawnSummaries.Clear();
        string? target = selectId ?? current?.Id;
        for (int i = 0; i < threadList.Items.Count; i++)
        {
            if (threadList.Items[i] is ThreadItem item && item.Record.Id == target)
            {
                threadList.SelectedIndex = i;
                break;
            }
        }
        if (list.Unreadable > 0)
        {
            providerStatus.ForeColor = DangerColor;
            providerStatus.Text = $"{list.Unreadable} saved thread(s) could not be read. Their files were left as they are.";
        }
    }

    void OpenSelectedThread()
    {
        if (threadList.SelectedItem is not ThreadItem item) return;
        if (current?.Id == item.Record.Id) return;
        try
        {
            LocalThread thread = engine.Open(item.Record, project);
            item.Thread = thread;
            ShowThread(thread);
        }
        catch (Exception ex) when (ex is InvalidOperationException or IOException or UnauthorizedAccessException)
        {
            ShowThread(null);
            composerNote.Text = ex.Message;
        }
    }

    void UpdateThreadRowHeight()
    {
        threadList.ItemHeight = Math.Max(18, TextRenderer.MeasureText("Ag", threadList.Font).Height + 6);
    }

    void DrawThreadItem(object? sender, DrawItemEventArgs e)
    {
        if (e.Index < 0 || e.Index >= threadList.Items.Count) return;
        e.DrawBackground();
        string text = threadList.GetItemText(threadList.Items[e.Index]) ?? string.Empty;
        TextRenderer.DrawText(
            e.Graphics,
            text,
            e.Font ?? threadList.Font,
            e.Bounds,
            e.ForeColor,
            TextFormatFlags.Left | TextFormatFlags.VerticalCenter | TextFormatFlags.EndEllipsis | TextFormatFlags.NoPrefix | TextFormatFlags.SingleLine);
        e.DrawFocusRectangle();
    }

    TimeSpan Now() => Stopwatch.GetElapsedTime(clockStart);

    void ShowThread(LocalThread? thread)
    {
        current = thread;
        drawnVersion = -1;
        drawnEntries = 0;
        drawnLive = string.Empty;
        liveStart = -1;
        approvalGesture.Show(null, Now());
        stoppedApprovalKey = null;
        answerSent = false;
        transcript.Clear();
        composerNote.Text = string.Empty;
        emptyState.Visible = thread is null;
        transcript.Visible = thread is not null;
        approvalPanel.Visible = false;
        allowButton.Enabled = denyButton.Enabled = false;
        if (thread is null)
        {
            threadTitle.Text = "No thread open";
            threadFacts.Text = project.Root;
            composer.Enabled = sendButton.Enabled = stopButton.Enabled = false;
            return;
        }
        DrawFrame();
    }

    void DrawFrame()
    {
        RefreshThreadRows();
        LocalThread? thread = current;
        if (thread is null) return;
        ThreadView view = thread.View;
        if (view.Version == drawnVersion) return;
        drawnVersion = view.Version;

        TranscriptRead read = thread.Read(drawnEntries);
        if (read.Entries.Count > 0)
        {
            RemoveLive();
            var text = new StringBuilder();
            foreach (TranscriptEntry entry in read.Entries) Format(entry, view.Record.Provider, text);
            transcript.AppendText(text.ToString());
            drawnEntries = read.Total;
        }
        DrawLive(read.Live, view.Record.Provider);

        threadTitle.Text = view.Record.Title;
        string model = view.ReportedModel ?? view.Record.Model ?? "the CLI's own model";
        threadFacts.Text = $"{LocalNames.Provider(view.Record.Provider)} · {LocalNames.Access(view.Record.Access)} · {model} · {LocalNames.Status(view.Status)}";
        bool canAnswer = view.Pending is not null && view.Status == ThreadStatus.WaitingForApproval;
        DrawApproval(view.Pending, canAnswer);

        bool running = view.Status is ThreadStatus.Working or ThreadStatus.WaitingForApproval or ThreadStatus.Stopping;
        composer.Enabled = view.Status != ThreadStatus.Closed;
        sendButton.Enabled = !running && !sending && view.Status != ThreadStatus.Closed;
        stopButton.Enabled = running;
        stopButton.Text = view.Status == ThreadStatus.Stopping ? "End &now" : "S&top";
    }

    void RefreshThreadRows()
    {
        for (int i = 0; i < threadList.Items.Count; i++)
        {
            if (threadList.Items[i] is not ThreadItem item || item.Thread is null) continue;
            string summary = item.ToString();
            if (drawnSummaries.TryGetValue(item.Record.Id, out string? drawn) && drawn == summary) continue;
            drawnSummaries[item.Record.Id] = summary;
            if (threadList.IsHandleCreated)
            {
                threadList.Invalidate(threadList.GetItemRectangle(i));
            }
        }
    }

    void RemoveLive()
    {
        if (liveStart < 0) return;
        transcript.Select(liveStart, transcript.TextLength - liveStart);
        transcript.SelectedText = string.Empty;
        liveStart = -1;
        drawnLive = string.Empty;
    }

    void DrawLive(string live, ProviderKind provider)
    {
        if (live == drawnLive) return;
        if (liveStart >= 0 && live.StartsWith(drawnLive, StringComparison.Ordinal))
        {
            transcript.AppendText(Windows(live[drawnLive.Length..]));
            drawnLive = live;
            return;
        }
        RemoveLive();
        if (live.Length == 0) return;
        liveStart = transcript.TextLength;
        transcript.AppendText($"{LocalNames.Provider(provider)}\r\n{Windows(live)}");
        drawnLive = live;
    }

    void DrawApproval(ApprovalRequest? request, bool canAnswer)
    {
        bool keyChanged = !string.Equals(request?.Key, approvalGesture.ShownKey, StringComparison.Ordinal);
        approvalGesture.Show(request?.Key, Now());
        if (keyChanged)
        {
            answerSent = false;
            if (!string.Equals(request?.Key, stoppedApprovalKey, StringComparison.Ordinal))
            {
                stoppedApprovalKey = null;
            }
            approvalPanel.Visible = request is not null;
            if (request is not null)
            {
                string what = request.Kind switch
                {
                    ApprovalKind.Command => "wants to run a command",
                    ApprovalKind.FileChange => "wants to change files",
                    ApprovalKind.Question => "has a question",
                    ApprovalKind.Tool => "wants to use a tool",
                    _ => "wants to act"
                };
                approvalTitle.Text = $"{request.Title}: the agent {what}";
                approvalDetail.Text = Windows(request.Detail);
            }
        }
        bool allowAnswers = canAnswer && request is not null && !answerSent
            && !string.Equals(request.Key, stoppedApprovalKey, StringComparison.Ordinal);
        allowButton.Enabled = denyButton.Enabled = allowAnswers;
    }

    void AnswerShown(bool allow)
    {
        LocalThread? thread = current;
        if (thread is null) return;
        ThreadView view = thread.View;
        bool canAnswer = view.Status == ThreadStatus.WaitingForApproval
            && view.Pending is not null
            && !answerSent
            && !string.Equals(view.Pending.Key, stoppedApprovalKey, StringComparison.Ordinal);
        string? key = approvalGesture.TryAnswer(allow, view.Pending?.Key, canAnswer, Now());
        if (key is null) return;
        answerSent = true;
        allowButton.Enabled = denyButton.Enabled = false;
        thread.Answer(key, allow);
    }

    async Task SendAsync()
    {
        LocalThread? thread = current;
        string text = composer.Text;
        if (thread is null || sending || string.IsNullOrWhiteSpace(text)) return;
        sending = true;
        sendButton.Enabled = false;
        composerNote.Text = string.Empty;
        try
        {
            string? refused = await thread.SendAsync(text);
            if (refused is null)
            {
                if (ReferenceEquals(current, thread) && composer.Text == text) composer.Clear();
            }
            else
            {
                composerNote.Text = refused;
            }
        }
        finally
        {
            sending = false;
            drawnVersion = -1;
        }
    }

    async Task CloseProjectAsync()
    {
        closeProjectButton.Enabled = false;
        closeProjectButton.Text = "Closing…";
        frame.Stop();
        await engine.CloseProjectAsync(project);
        ProjectClosed?.Invoke(this, EventArgs.Empty);
    }

    static void Format(TranscriptEntry entry, ProviderKind provider, StringBuilder text)
    {
        switch (entry.Kind)
        {
            case EntryKind.Prompt:
                text.Append("You\r\n").Append(Windows(entry.Text)).Append("\r\n\r\n");
                break;
            case EntryKind.Reply:
                text.Append(LocalNames.Provider(provider));
                if (entry.Detail == "interrupted") text.Append(" (stopped early)");
                text.Append("\r\n").Append(Windows(entry.Text)).Append("\r\n\r\n");
                break;
            case EntryKind.Tool:
                text.Append("  > ").Append(entry.Text);
                string? first = entry.Detail?.Split('\n', 2)[0];
                if (!string.IsNullOrEmpty(first)) text.Append(": ").Append(first);
                text.Append("\r\n");
                break;
            case EntryKind.Approval:
                text.Append("  ? ").Append(entry.Text).Append("\r\n");
                break;
            case EntryKind.Notice:
                text.Append("  · ").Append(Windows(entry.Text)).Append("\r\n");
                break;
            case EntryKind.TurnEnd when entry.Text == "completed":
                text.Append("\r\n");
                break;
            case EntryKind.TurnEnd:
                text.Append("  [").Append(entry.Text).Append(']');
                if (!string.IsNullOrEmpty(entry.Detail)) text.Append(' ').Append(Windows(entry.Detail));
                text.Append("\r\n\r\n");
                break;
        }
    }

    static string Windows(string text) => text.Replace("\r\n", "\n", StringComparison.Ordinal).Replace("\n", "\r\n", StringComparison.Ordinal);

    sealed class ApprovalButton(Action onKeyDown, Action onKeyRepeat) : Button
    {
        const int WmKeyDown = 0x0100;
        const long VkReturn = 0x0D;
        const long VkSpace = 0x20;
        const long RepeatBit = 1L << 30;

        protected override void WndProc(ref Message m)
        {
            if (m.Msg == WmKeyDown && m.WParam.ToInt64() is VkReturn or VkSpace)
            {
                if ((m.LParam.ToInt64() & RepeatBit) != 0)
                {
                    onKeyRepeat();
                    return;
                }
                onKeyDown();
            }
            base.WndProc(ref m);
        }
    }

    sealed class ThreadItem(ThreadRecord record, LocalThread? thread)
    {
        public ThreadRecord Record { get; } = record;

        public LocalThread? Thread { get; set; } = thread;

        public override string ToString()
        {
            if (Thread is null)
            {
                return $"{Record.Title}  ·  {LocalNames.Provider(Record.Provider)}, {LocalNames.Access(Record.Access)}";
            }
            ThreadView view = Thread.View;
            return $"{view.Record.Title}  ·  {LocalNames.Provider(view.Record.Provider)}, {LocalNames.Access(view.Record.Access)}  ·  {LocalNames.Status(view.Status)}";
        }
    }
}
