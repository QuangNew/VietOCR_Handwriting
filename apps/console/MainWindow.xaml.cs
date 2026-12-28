using System;
using System.Diagnostics;
using System.IO;
using System.IO.Pipes;
using System.Linq;
using System.Net.Http;
using System.Net.NetworkInformation;
using System.Text.Json;
using System.Text.RegularExpressions;
using System.Threading;
using System.Threading.Tasks;
using System.Windows;
using System.Windows.Media;
using System.Windows.Threading;
using Forms = System.Windows.Forms;

namespace VietControl;

public partial class MainWindow : Window
{
    static readonly HttpClient Http = new(new HttpClientHandler { UseProxy=false, AllowAutoRedirect=false })
        { Timeout=TimeSpan.FromSeconds(2) };
    readonly Forms.NotifyIcon tray = new();
    readonly DispatcherTimer timer = new() { Interval=TimeSpan.FromSeconds(3) };
    readonly string repo, tunnel, logs;
    bool exiting, working, refreshing, aiOn, tunnelOn;
    record Load(bool Ready, int IdleWorkers, int BusyWorkers, int QueuedJobs, double? CpuPercent, double? RamUsedPercent, int StartingWorkers, bool LowMemory, bool Initialized, bool AcceptingRequests);
    static readonly Brush Green=new SolidColorBrush(Color.FromRgb(183,231,139));

    [STAThread]
    public static void Main()
    {
        using var single=new Mutex(true,@"Local\VietHandOCR-Console",out var first);
        using var wake=new EventWaitHandle(false,EventResetMode.AutoReset,@"Local\VietHandOCR-Show");
        if(!first){wake.Set();return;}
        try {
            var app=new Application();
            var window=new MainWindow();
            var signal=ThreadPool.RegisterWaitForSingleObject(wake,(_,_)=>app.Dispatcher.InvokeAsync(window.Restore),null,-1,false);
            app.Run(window);
            signal.Unregister(null);
        } catch(Exception e){MessageBox.Show(e.GetBaseException().Message,"VietHandOCR");}
    }

    public MainWindow()
    {
        InitializeComponent();
        var dir=new DirectoryInfo(AppContext.BaseDirectory);
        while(dir!=null && !File.Exists(Path.Combine(dir.FullName,"tools","Start-ComputeTunnel.ps1")))dir=dir.Parent;
        repo=dir?.FullName ?? throw new Exception("Hãy chạy trong thư mục VietOCR_Handwriting.");
        tunnel=Path.Combine(repo,".toolchain","refactor","tunnels");
        logs=Path.Combine(repo,"services","compute","runtime","logs");
        Directory.CreateDirectory(logs);
        Machine.Text=Environment.MachineName;
        tray.Icon=System.Drawing.Icon.ExtractAssociatedIcon(Environment.ProcessPath!);
        tray.Text="VietHandOCR · Máy OCR";
        tray.ContextMenuStrip=new Forms.ContextMenuStrip();
        tray.ContextMenuStrip.Items.Add("Mở điều khiển",null,(_,_)=>Restore());
        tray.ContextMenuStrip.Items.Add("Mở web admin",null,(_,_)=>Open("https://admin.quangnew.tech"));
        tray.ContextMenuStrip.Items.Add("Thoát app · giữ dịch vụ",null,(_,_)=>{exiting=true;Close();});
        tray.DoubleClick+=(_,_)=>Restore();
        tray.Visible=true;
        Closing+=(_,e)=>{if(!exiting){e.Cancel=true;Hide();}};
        Closed+=(_,_)=>{timer.Stop();tray.Dispose();};
        timer.Tick+=async (_,_)=>await Refresh();
        Loaded+=async (_,_)=>{await Refresh();timer.Start();};
    }
    void Restore(){ Show();WindowState=WindowState.Normal;Activate(); }
    void TrayHide(object sender,RoutedEventArgs e)=>Hide();
    void Open(string path)
    {
        try{Process.Start(new ProcessStartInfo(path){UseShellExecute=true});}
        catch(Exception e){Message.Text=e.Message;}
    }
    void Admin(object sender,RoutedEventArgs e)=>Open("https://admin.quangnew.tech");
    void Logs(object sender,RoutedEventArgs e)=>Open(logs);
    void TunnelLogs(object sender,RoutedEventArgs e)=>Open(tunnel);

    static async Task<int> ServerPid()
    {
        try {
            var live=JsonSerializer.Deserialize<JsonElement>(await Http.GetStringAsync("http://127.0.0.1:5080/api/health/live"));
            if(live.GetProperty("status").GetString()=="alive")
                return live.TryGetProperty("pid",out var pid) && pid.TryGetInt32(out var id) ? id : -1;
        }catch(Exception){ }
        return IPGlobalProperties.GetIPGlobalProperties().GetActiveTcpListeners().Any(x=>x.Port==5080) ? -1 : 0;
    }

    static async Task<string> Command(int id, byte command)
    {
        using var timeout=new CancellationTokenSource(2000);
        using var pipe=new NamedPipeClientStream(".", $"VietHandOCR-{id}",PipeDirection.InOut,
            PipeOptions.CurrentUserOnly|PipeOptions.Asynchronous);
        await pipe.ConnectAsync(800,timeout.Token);
        await pipe.WriteAsync(new[]{command},timeout.Token);
        using var reader=new StreamReader(pipe);
        return await reader.ReadLineAsync(timeout.Token) ?? throw new IOException("Máy OCR đã ngắt kết nối.");
    }
    bool TunnelRunning()
    {
        try {
            var info=JsonSerializer.Deserialize<JsonElement>(File.ReadAllText(Path.Combine(tunnel,"compute-process.json")));
            using var proc=Process.GetProcessById(info.GetProperty("pid").GetInt32());
            return string.Equals(proc.MainModule?.FileName,Path.Combine(repo,".toolchain","cloudflared","cloudflared-windows-amd64.exe"),StringComparison.OrdinalIgnoreCase);
        }catch(Exception){return false;}
    }
    async Task<int> Connections()
    {
        try {
            using var file=new FileStream(Path.Combine(tunnel,"compute.err.log"),FileMode.Open,FileAccess.Read,FileShare.ReadWrite|FileShare.Delete);
            using var reader=new StreamReader(file);
            var buffer=new char[16384];
            var head=new string(buffer,0,reader.ReadBlock(buffer,0,buffer.Length));
            var port=Regex.Match(head,@"Starting metrics server on 127\.0\.0\.1:(\d+)/metrics").Groups[1].Value;
            if(port.Length>0) return JsonSerializer.Deserialize<JsonElement>(await Http.GetStringAsync($"http://127.0.0.1:{port}/ready")).GetProperty("readyConnections").GetInt32();
        }catch(Exception){ }
        return 0;
    }
    async Task Refresh()
    {
        if(working||refreshing)return;
        refreshing=true;
        try {
            int pid=await ServerPid();
            Load? stats=null;
            if(pid>0)try{stats=JsonSerializer.Deserialize<Load>(await Command(pid,0));}catch(Exception){ }
            bool running=TunnelRunning();
            int links=running?await Connections():0;
            if(working)return;
            aiOn=pid!=0;
            tunnelOn=running;
            AiStatus.Text=pid==0?"Đã dừng":pid<0?"Cổng 5080 đang được sử dụng":stats==null?"Chưa có dữ liệu điều khiển":
                !stats.AcceptingRequests?"Đang bảo trì":stats.Ready?$"Sẵn sàng  ·  {stats.BusyWorkers} worker đang bận":
                !stats.Initialized?"Đang kết nối dữ liệu…":stats.StartingWorkers>0?"Đang nạp model…":
                stats.LowMemory?"Thiếu RAM · Giải phóng rồi khởi động lại":"Chưa có worker · Xem web admin";
            AiStatus.Foreground=stats?.Ready==true?Green:Brushes.LightGray;
            Workers.Text=stats==null?"—":(stats.IdleWorkers+stats.BusyWorkers).ToString();
            Queue.Text=stats?.QueuedJobs.ToString()??"—";
            Cpu.Text=stats?.CpuPercent is double c?$"{c:F0}%":"—";
            Ram.Text=stats?.RamUsedPercent is double r?$"{r:F0}%":"—";
            TunnelStatus.Text=!running?"Đã dừng":links>0?$"Trực tuyến  ·  {links} kết nối":"Chưa xác nhận kết nối";
            TunnelStatus.Foreground=links>0?Green:Brushes.LightGray;
            AiSwitch.Content=aiOn?"Dừng":"Bật";
            TunnelSwitch.Content=tunnelOn?"Dừng":"Bật";
            AiSwitch.IsEnabled=pid==0||stats!=null;
            Start.IsEnabled=!aiOn||!tunnelOn;
            Stop.IsEnabled=(aiOn||tunnelOn)&&(pid==0||stats!=null);
            Restart.IsEnabled=Stop.IsEnabled;
        }catch(Exception e){Message.Text=e.Message;}
        finally{refreshing=false;}
    }

    async Task Run(string script,bool stop=false)
    {
        var start=new ProcessStartInfo("pwsh.exe"){WorkingDirectory=repo,CreateNoWindow=true,UseShellExecute=false,
            RedirectStandardOutput=true,RedirectStandardError=true};
        foreach(var arg in new[]{"-NoProfile","-NonInteractive","-File",script})start.ArgumentList.Add(arg);
        if(stop)start.ArgumentList.Add("-Stop");
        using var proc=Process.Start(start) ?? throw new Exception("Không mở được PowerShell 7.");
        // Drain pipes concurrently without BeginOutputReadLine so WaitForExitAsync waits only
        // on pwsh.exe itself and cannot deadlock if a background daemon inherits pipe handles.
        using var drain=new CancellationTokenSource();
        var output=proc.StandardOutput.ReadToEndAsync(drain.Token);
        var errors=proc.StandardError.ReadToEndAsync(drain.Token);
        using var timeout=new CancellationTokenSource(TimeSpan.FromMinutes(3));
        try
        {
            await proc.WaitForExitAsync(timeout.Token);
        }
        catch(OperationCanceledException)
        {
            try{proc.Kill(entireProcessTree:false);}catch{}
            throw new Exception("Lệnh quá thời gian chờ (3 phút). Kiểm tra Nhật ký AI.");
        }
        if(proc.ExitCode!=0){
            await Task.WhenAny(Task.WhenAll(output,errors),Task.Delay(500));
            var log=(output.IsCompletedSuccessfully?output.Result:"")+(errors.IsCompletedSuccessfully?errors.Result:"");
            drain.Cancel();
            await File.WriteAllTextAsync(Path.Combine(logs,"launcher-error.log"),log);
            throw new Exception("Lệnh thất bại. Xem launcher-error.log trong Nhật ký AI.");
        }
        drain.Cancel();
        _ = output.ContinueWith(_=>{},TaskContinuationOptions.OnlyOnFaulted);
        _ = errors.ContinueWith(_=>{},TaskContinuationOptions.OnlyOnFaulted);
    }
    async Task StartAI()
    {
        var pid=await ServerPid();
        if(pid>0)return;
        if(pid<0)throw new Exception("Cổng 5080 đang bận. Hãy kiểm tra cửa sổ server cũ.");
        Message.Text="Đang chuẩn bị máy OCR…";
        await Run("tools/Start-AiBackground.ps1");
        for(int i=0;i<40;i++){await Task.Delay(500); if(await ServerPid()>0)return;}
        throw new Exception("Chưa kết nối được máy OCR. Kiểm tra Nhật ký AI.");
    }
    async Task StopAI()
    {
        int id=await ServerPid();
        if(id==0)return;
        if(id<0)throw new Exception("Không xác định được máy OCR. Đã giữ nguyên tiến trình.");
        using var proc=Process.GetProcessById(id);
        if(await Command(id,1)!="stopping") throw new Exception("Máy OCR còn việc. Đợi xử lý xong rồi thử lại.");
        Message.Text="Đang dừng worker và giải phóng bộ nhớ…";
        using var timeout=new CancellationTokenSource(40000);
        await proc.WaitForExitAsync(timeout.Token);
    }
    async Task Tunnel(bool on)
    {
        await Run("tools/Start-ComputeTunnel.ps1",!on);
        if(TunnelRunning()!=on)throw new Exception("Chưa đổi được trạng thái tunnel. Kiểm tra Log tunnel.");
    }
    async Task ActionAsync(Func<Task> task)
    {
        if(working)return;
        working=true;
        Start.IsEnabled=Stop.IsEnabled=Restart.IsEnabled=AiSwitch.IsEnabled=TunnelSwitch.IsEnabled=false;
        Message.Text="Đang thực hiện…";
        try{await task();Message.Text="Đã thực hiện lệnh. Trạng thái cập nhật mỗi 3 giây.";}
        catch(Exception e){Message.Text=e.Message;}
        finally{working=false;TunnelSwitch.IsEnabled=true;await Refresh();}
    }
    async void ToggleAI(object sender,RoutedEventArgs e)=>await ActionAsync(aiOn?StopAI:StartAI);
    async void ToggleTunnel(object sender,RoutedEventArgs e)=>await ActionAsync(()=>Tunnel(!tunnelOn));
    async void StartAll(object sender,RoutedEventArgs e)=>await ActionAsync(async()=>{await StartAI();await Tunnel(true);});
    async void StopAll(object sender,RoutedEventArgs e)=>await ActionAsync(async()=>{await StopAI();await Tunnel(false);});
    async void RestartAll(object sender,RoutedEventArgs e)=>await ActionAsync(async()=>{await StopAI();await Tunnel(false);await StartAI();await Tunnel(true);});
}
