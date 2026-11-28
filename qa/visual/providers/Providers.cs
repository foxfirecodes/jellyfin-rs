using System.Text;
using MediaBrowser.Common.Plugins;
using MediaBrowser.Controller;
using MediaBrowser.Controller.Entities;
using MediaBrowser.Controller.Entities.TV;
using MediaBrowser.Controller.Plugins;
using MediaBrowser.Controller.Providers;
using MediaBrowser.Controller.Subtitles;
using MediaBrowser.Model.Entities;
using MediaBrowser.Model.Providers;
using Microsoft.Extensions.DependencyInjection;

namespace VisualQaProviders;

public sealed class Plugin : BasePlugin
{
    public Plugin()
    {
        var assembly = typeof(Plugin).Assembly;
        SetAttributes(assembly.Location, Path.GetDirectoryName(assembly.Location)!, assembly.GetName().Version!);
    }

    public override string Name => "Visual QA Providers";
    public override Guid Id { get; } = new("f4a8cfb7-9846-4655-b310-fd0697322d61");

    internal const string EpisodeName = "Night Shift S01E04.mp4";
}

public sealed class ServiceRegistrator : IPluginServiceRegistrator
{
    public void RegisterServices(IServiceCollection services, IServerApplicationHost applicationHost) =>
        services.AddSingleton<ISubtitleProvider, SubtitleProvider>();
}

public sealed class ArtworkProvider : IRemoteImageProvider
{
    private static readonly HttpClient Http = new();
    private static readonly string ArtworkUrl =
        $"http://127.0.0.1:{Environment.GetEnvironmentVariable("VISUAL_QA_ARTWORK_PORT")}/web/visual-qa-artwork.png";

    public string Name => "Visual QA Artwork";

    public bool Supports(BaseItem item) =>
        item is Episode && Path.GetFileName(item.Path) == Plugin.EpisodeName;

    public IEnumerable<ImageType> GetSupportedImages(BaseItem item) => [ImageType.Primary];

    public Task<IEnumerable<RemoteImageInfo>> GetImages(BaseItem item, CancellationToken cancellationToken)
    {
        cancellationToken.ThrowIfCancellationRequested();
        return Task.FromResult<IEnumerable<RemoteImageInfo>>(
        [
            new()
            {
                ProviderName = Name,
                Type = ImageType.Primary,
                Url = ArtworkUrl,
                Width = 320,
                Height = 180
            }
        ]);
    }

    public Task<HttpResponseMessage> GetImageResponse(string url, CancellationToken cancellationToken) =>
        url == ArtworkUrl
            ? Http.GetAsync(ArtworkUrl, cancellationToken)
            : throw new ArgumentException("Unknown fixture artwork", nameof(url));
}

public sealed class SubtitleProvider : ISubtitleProvider
{
    private const string SubtitleId = "admin-episode-es";
    private const string Language = "spa";

    public string Name => "Visual QA Subtitles";
    public IEnumerable<VideoContentType> SupportedMediaTypes => [VideoContentType.Episode];

    public Task<IEnumerable<RemoteSubtitleInfo>> Search(SubtitleSearchRequest request, CancellationToken cancellationToken)
    {
        cancellationToken.ThrowIfCancellationRequested();
        if (request.IsAutomated || Path.GetFileName(request.MediaPath) != Plugin.EpisodeName
            || request.TwoLetterISOLanguageName != "es")
        {
            return Task.FromResult(Enumerable.Empty<RemoteSubtitleInfo>());
        }

        return Task.FromResult<IEnumerable<RemoteSubtitleInfo>>(
        [
            new()
            {
                Id = SubtitleId,
                ProviderName = Name,
                Name = "Admin Test Episode Spanish.srt",
                Format = "srt",
                ThreeLetterISOLanguageName = Language,
                IsHashMatch = true
            }
        ]);
    }

    public Task<SubtitleResponse> GetSubtitles(string id, CancellationToken cancellationToken)
    {
        cancellationToken.ThrowIfCancellationRequested();
        if (id != SubtitleId)
        {
            throw new ArgumentException("Unknown fixture subtitle", nameof(id));
        }

        return Task.FromResult(new SubtitleResponse
        {
            Format = "srt",
            Language = Language,
            Stream = new MemoryStream(Encoding.UTF8.GetBytes(
                "1\n00:00:01,000 --> 00:00:08,000\nSpanish subtitle from the Visual QA provider.\n"))
        });
    }
}
