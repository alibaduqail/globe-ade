using System.ComponentModel;
using System.Diagnostics;
using System.Runtime.InteropServices;
using System.Text;
using System.Threading.Channels;
using Microsoft.Win32.SafeHandles;

namespace Globe.Native.Local;

/// <summary>
/// One running provider CLI. It starts the program directly with an argument
/// list, never through a shell, in a folder that was just checked. Output lines
/// and the exit are reported through callbacks, and writes never block the caller.
/// </summary>
public sealed class ProviderProcess : IDisposable
{
    /// <summary>The largest line Globe accepts from a provider.</summary>
    public const int MaxLineChars = 16 * 1024 * 1024;

    static readonly UTF8Encoding Utf8 = new(encoderShouldEmitUTF8Identifier: false);

    readonly Process process;
    Task watcher = Task.CompletedTask;
    readonly Channel<string> writes = Channel.CreateUnbounded<string>(new UnboundedChannelOptions { SingleReader = true });
    int killed;

    ProviderProcess(Process process) => this.process = process;

    public int Id => process.Id;

    public bool HasExited
    {
        get
        {
            try
            {
                return process.HasExited;
            }
            catch (InvalidOperationException)
            {
                return true;
            }
        }
    }

    /// <summary>Starts the provider. Throws <see cref="InvalidOperationException"/> when it can't start.</summary>
    public static ProviderProcess Start(
        ProviderCommand command,
        IReadOnlyList<string> arguments,
        CheckedFolder folder,
        IReadOnlyList<string> removedVariables,
        IReadOnlyDictionary<string, string> addedVariables,
        Action<string> onLine,
        Action<int?, bool> onExit)
    {
        var info = new ProcessStartInfo
        {
            FileName = command.FileName,
            WorkingDirectory = folder.Path,
            UseShellExecute = false,
            CreateNoWindow = true,
            RedirectStandardInput = true,
            RedirectStandardOutput = true,
            RedirectStandardError = true,
            StandardInputEncoding = Utf8,
            StandardOutputEncoding = Utf8,
            StandardErrorEncoding = Utf8
        };
        foreach (string prefix in command.PrefixArguments) info.ArgumentList.Add(prefix);
        foreach (string argument in arguments) info.ArgumentList.Add(argument);
        foreach (string name in removedVariables) info.Environment.Remove(name);
        foreach (var (name, value) in addedVariables) info.Environment[name] = value;

        Process process;
        try
        {
            process = Process.Start(info) ?? throw new InvalidOperationException($"Could not start {command.Description}.");
        }
        catch (Exception ex) when (ex is Win32Exception or IOException or PlatformNotSupportedException)
        {
            throw new InvalidOperationException($"Could not start {command.Description}: {ex.Message}", ex);
        }

        var child = new ProviderProcess(process);
        if (OperatingSystem.IsWindows() && !KillOnCloseJob.Assign(process) && !child.HasExited)
        {
            // Never write a prompt to a process we cannot supervise.
            child.Kill();
            process.Dispose();
            throw new InvalidOperationException("Windows could not assign the provider to Globe's process job.");
        }

        Task reader = Task.Run(() => child.ReadLinesAsync(onLine));
        // Diagnostics can contain credentials, so they are read and dropped.
        _ = Task.Run(() => DrainAsync(process.StandardError.BaseStream));
        _ = Task.Run(() => child.WriteLoopAsync());
        child.watcher = Task.Run(() => child.WatchExitAsync(reader, onExit));
        return child;
    }

    /// <summary>Queues a line for stdin. It returns at once even if the child isn't reading.</summary>
    public void Write(string line) => writes.Writer.TryWrite(line);

    /// <summary>Closes stdin after the queued lines, which ends both CLIs cleanly.</summary>
    public void CloseInput() => writes.Writer.TryComplete();

    /// <summary>Ends the process and everything it started.</summary>
    public void Kill()
    {
        if (Interlocked.Exchange(ref killed, 1) == 1) return;
        writes.Writer.TryComplete();
        try
        {
            process.Kill(entireProcessTree: true);
        }
        catch (Exception ex) when (ex is InvalidOperationException or Win32Exception or NotSupportedException or AggregateException)
        {
        }
    }

    public bool WasKilled => Volatile.Read(ref killed) == 1;

    /// <summary>Closes stdin, waits up to <paramref name="grace"/>, then kills what is left.</summary>
    public async Task EndAsync(TimeSpan grace)
    {
        CloseInput();
        if (await Task.WhenAny(watcher, Task.Delay(grace)).ConfigureAwait(false) != watcher)
        {
            Kill();
            // The reader allows one second for a pipe inherited by a grandchild.
            // Bound this last wait even if the OS refuses to terminate the process.
            await Task.WhenAny(watcher, Task.Delay(TimeSpan.FromSeconds(2))).ConfigureAwait(false);
        }
    }

    /// <summary>Kills a process that is still running. The exit watcher releases it.</summary>
    public void Dispose()
    {
        if (!HasExited) Kill();
    }

    async Task ReadLinesAsync(Action<string> onLine)
    {
        var reader = process.StandardOutput;
        var line = new StringBuilder();
        char[] buffer = new char[8192];
        try
        {
            while (true)
            {
                int count = await reader.ReadAsync(buffer.AsMemory()).ConfigureAwait(false);
                if (count == 0) break;
                for (int i = 0; i < count; i++)
                {
                    char c = buffer[i];
                    if (c == '\n')
                    {
                        if (line.Length > 0 && line[^1] == '\r') line.Length--;
                        if (line.Length > 0) onLine(line.ToString());
                        line.Clear();
                    }
                    else if (line.Length >= MaxLineChars)
                    {
                        // One line this large can only be broken output. Stop the process.
                        Kill();
                        return;
                    }
                    else
                    {
                        line.Append(c);
                    }
                }
            }
            if (line.Length > 0) onLine(line.ToString());
        }
        catch (Exception ex) when (ex is IOException or ObjectDisposedException or InvalidOperationException)
        {
        }
    }

    async Task WriteLoopAsync()
    {
        var stdin = process.StandardInput;
        try
        {
            await foreach (string line in writes.Reader.ReadAllAsync().ConfigureAwait(false))
            {
                await stdin.WriteAsync(line.AsMemory()).ConfigureAwait(false);
                await stdin.WriteAsync("\n".AsMemory()).ConfigureAwait(false);
                await stdin.FlushAsync().ConfigureAwait(false);
            }
        }
        catch (Exception ex) when (ex is IOException or ObjectDisposedException or InvalidOperationException)
        {
        }
        finally
        {
            try
            {
                stdin.Close();
            }
            catch (Exception ex) when (ex is IOException or ObjectDisposedException)
            {
            }
        }
    }

    async Task WatchExitAsync(Task reader, Action<int?, bool> onExit)
    {
        int? code = null;
        try
        {
            // Exit is watched apart from the pipes: a grandchild may hold stdout open.
            await process.WaitForExitAsync().ConfigureAwait(false);
            code = process.ExitCode;
        }
        catch (InvalidOperationException)
        {
        }
        // Lines already written before the exit still arrive first.
        await Task.WhenAny(reader, Task.Delay(TimeSpan.FromSeconds(1))).ConfigureAwait(false);
        writes.Writer.TryComplete();
        onExit(code, WasKilled);
        process.Dispose();
    }

    static async Task DrainAsync(Stream stream)
    {
        try
        {
            await stream.CopyToAsync(Stream.Null).ConfigureAwait(false);
        }
        catch (Exception ex) when (ex is IOException or ObjectDisposedException)
        {
        }
    }
}

/// <summary>
/// A Windows job that ends every provider process when Globe itself ends,
/// including a crash, so no agent outlives the window that supervised it.
/// </summary>
static class KillOnCloseJob
{
    const int ExtendedLimitInformation = 9;
    const uint KillOnJobClose = 0x2000;

    static readonly Lazy<SafeJobHandle?> Job = new(Create);

    public static bool Assign(Process process)
    {
        if (!OperatingSystem.IsWindows()) return false;
        SafeJobHandle? job = Job.Value;
        if (job is null || job.IsInvalid) return false;
        try
        {
            return AssignProcessToJobObject(job, process.SafeHandle);
        }
        catch (InvalidOperationException)
        {
            return false;
        }
    }

    static SafeJobHandle? Create()
    {
        if (!OperatingSystem.IsWindows()) return null;
        SafeJobHandle job = CreateJobObjectW(IntPtr.Zero, IntPtr.Zero);
        if (job.IsInvalid) return null;
        var limits = new ExtendedLimits();
        limits.Basic.LimitFlags = KillOnJobClose;
        if (!SetInformationJobObject(job, ExtendedLimitInformation, ref limits, (uint)Marshal.SizeOf<ExtendedLimits>()))
        {
            job.Dispose();
            return null;
        }
        return job;
    }

    [DllImport("kernel32.dll", SetLastError = true)]
    static extern SafeJobHandle CreateJobObjectW(IntPtr attributes, IntPtr name);

    [DllImport("kernel32.dll", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    static extern bool SetInformationJobObject(SafeJobHandle job, int infoClass, ref ExtendedLimits info, uint length);

    [DllImport("kernel32.dll", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    static extern bool AssignProcessToJobObject(SafeJobHandle job, SafeProcessHandle process);

#pragma warning disable CS0649 // Windows reads and fills these fields.
    [StructLayout(LayoutKind.Sequential)]
    struct BasicLimits
    {
        public long PerProcessUserTimeLimit;
        public long PerJobUserTimeLimit;
        public uint LimitFlags;
        public UIntPtr MinimumWorkingSetSize;
        public UIntPtr MaximumWorkingSetSize;
        public uint ActiveProcessLimit;
        public UIntPtr Affinity;
        public uint PriorityClass;
        public uint SchedulingClass;
    }

    [StructLayout(LayoutKind.Sequential)]
    struct IoCounters
    {
        public ulong ReadOperationCount;
        public ulong WriteOperationCount;
        public ulong OtherOperationCount;
        public ulong ReadTransferCount;
        public ulong WriteTransferCount;
        public ulong OtherTransferCount;
    }

    [StructLayout(LayoutKind.Sequential)]
    struct ExtendedLimits
    {
        public BasicLimits Basic;
        public IoCounters Io;
        public UIntPtr ProcessMemoryLimit;
        public UIntPtr JobMemoryLimit;
        public UIntPtr PeakProcessMemoryUsed;
        public UIntPtr PeakJobMemoryUsed;
    }
#pragma warning restore CS0649

    sealed class SafeJobHandle : SafeHandleZeroOrMinusOneIsInvalid
    {
        public SafeJobHandle() : base(ownsHandle: true)
        {
        }

        protected override bool ReleaseHandle() => CloseHandle(handle);

        [DllImport("kernel32.dll", SetLastError = true)]
        [return: MarshalAs(UnmanagedType.Bool)]
        static extern bool CloseHandle(IntPtr handle);
    }
}
