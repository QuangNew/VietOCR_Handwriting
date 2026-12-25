using System.IO.Pipes;
using System.Text.Json;

namespace VietOcr.Server;

// No HTTP shutdown endpoint. Only the Windows user running this server can connect.
public sealed class LocalControl(ServerLoadMonitor monitor, Coordinator coordinator, V2Spool spool,
    ServerOptions options, IHostApplicationLifetime host, ILogger<LocalControl> log) : BackgroundService
{
    protected override async Task ExecuteAsync(CancellationToken stoppingToken)
    {
        var name = $"VietHandOCR-{Environment.ProcessId}";
        while (!stoppingToken.IsCancellationRequested)
        {
            try
            {
                await using var pipe = new NamedPipeServerStream(name, PipeDirection.InOut, 1,
                    PipeTransmissionMode.Byte, PipeOptions.Asynchronous | PipeOptions.CurrentUserOnly);
                await pipe.WaitForConnectionAsync(stoppingToken);
                using var timeout = CancellationTokenSource.CreateLinkedTokenSource(stoppingToken);
                timeout.CancelAfter(2000);
                var token = timeout.Token;
                var command = new byte[1];
                if (await pipe.ReadAsync(command, token) != 1) continue;
                using var writer = new StreamWriter(pipe) { AutoFlush = true };
                if (command[0] == 0)
                {
                    var sample = monitor.Current;
                    var status = new {
                        sample.Ready, sample.IdleWorkers, sample.BusyWorkers, sample.StartingWorkers,
                        sample.QueuedJobs, sample.CpuPercent, sample.RamUsedPercent,
                        LowMemory = Hardware.Ram().AvailableMiB < coordinator.RequiredRamMiB + options.ReserveRamMiB,
                        Initialized = coordinator.Ready, options.AcceptingRequests
                    };
                    await writer.WriteLineAsync(JsonSerializer.Serialize(status).AsMemory(), token);
                }
                else if (command[0] == 1)
                {
                    if (!await coordinator.Admission.WaitAsync(0, token))
                    {
                        await writer.WriteLineAsync("busy".AsMemory(), token);
                        continue;
                    }
                    try
                    {
                        if (spool.Uploading || coordinator.Uploads.CurrentCount < options.ConcurrentUploads ||
                            coordinator.HasWork)
                        {
                            await writer.WriteLineAsync("busy".AsMemory(), token);
                            continue;
                        }
                        await writer.WriteLineAsync("stopping".AsMemory(), token);
                        options.AcceptingRequests = false;
                        host.StopApplication();
                        return;
                    }
                    finally { coordinator.Admission.Release(); }
                }
            }
            catch (OperationCanceledException) { }
            catch (IOException) { await Task.Delay(250, stoppingToken); }
            catch (UnauthorizedAccessException) { log.LogWarning("Local control pipe unavailable"); return; }
        }
    }
}
