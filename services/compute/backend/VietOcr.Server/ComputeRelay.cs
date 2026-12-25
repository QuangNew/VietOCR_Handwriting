using System.Security.Claims;

namespace VietOcr.Server;

// The only remote operations allowed by the hosted dashboard. No generic URL proxy.
public sealed class ComputeRelay(IConfiguration config) : IDisposable
{
    public const string Path = "/api/internal/v2/control";
    private readonly HttpClient http = new(new HttpClientHandler { AllowAutoRedirect=false, UseCookies=false })
    {
        BaseAddress=new Uri("https://ocr.quangnew.tech"+Path+"/"),
        Timeout=TimeSpan.FromSeconds(90)
    };

    public static void Map(RouteGroupBuilder routes)
    {
        foreach (var path in new[]{"snapshot","workers","devices","settings"})
            routes.MapGet("/"+path,(HttpContext ctx,ComputeRelay relay)=>relay.Send(ctx,path));
        routes.MapPost("/workers",(HttpContext ctx,ComputeRelay relay)=>relay.Send(ctx,"workers"));
        routes.MapPut("/settings",(HttpContext ctx,ComputeRelay relay)=>relay.Send(ctx,"settings"));
        routes.MapPost("/queue/cancel-pending",(HttpContext ctx,ComputeRelay relay)=>relay.Send(ctx,"queue/cancel-pending"));
        foreach(var path in new[]{"workers","jobs"})
            routes.MapDelete("/"+path+"/{id:regex(^[A-Za-z0-9_-]+$)}",
                (string id,HttpContext ctx,ComputeRelay relay)=>relay.Send(ctx,path+"/"+id));
    }

    private async Task<IResult> Send(HttpContext ctx,string path)
    {
        var offline=Results.Json(new {error="compute_unreachable",message="Không kết nối được máy OCR."},statusCode:502);
        if(config["ControlRelayKey"] is not {Length:>=32} token)return offline;
        using var req=new HttpRequestMessage(new HttpMethod(ctx.Request.Method),path);
        req.Headers.Authorization=new("Bearer",token);
        req.Headers.Add("X-Control-Admin",ctx.User.FindFirstValue(ClaimTypes.NameIdentifier));
        if(config["AccessClientId"] is {Length:>0} clientId)
        {
            req.Headers.Add("CF-Access-Client-Id",clientId);
            req.Headers.Add("CF-Access-Client-Secret",config["AccessClientSecret"]);
        }
        if(ctx.Request.HasJsonContentType() && ctx.Request.Method is "POST" or "PUT")
        {
            var body=new MemoryStream();
            await ctx.Request.Body.CopyToAsync(body,ctx.RequestAborted);
            body.Position=0;
            req.Content=new StreamContent(body);
            req.Content.Headers.ContentType=new("application/json");
        }
        try
        {
            using var timeout=CancellationTokenSource.CreateLinkedTokenSource(ctx.RequestAborted);
            if(ctx.Request.Method=="GET") timeout.CancelAfter(TimeSpan.FromSeconds(5));
            using var res=await http.SendAsync(req,timeout.Token);
            var status=(int)res.StatusCode;
            if(status is 401 or 403 or 404 or >=500 || status is >=300 and <400)return offline;
            if(res.Content.Headers.ContentLength==0)return Results.StatusCode(status);
            if(res.Content.Headers.ContentType?.MediaType!="application/json")return offline;
            return Results.Content(await res.Content.ReadAsStringAsync(timeout.Token),"application/json",statusCode:status);
        }
        catch(HttpRequestException){return offline;}
        catch(OperationCanceledException) when(!ctx.RequestAborted.IsCancellationRequested){return offline;}
    }
    public void Dispose()=>http.Dispose();
}
