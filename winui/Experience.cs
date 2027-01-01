using System.Text.Json;
using Microsoft.UI;
using Microsoft.UI.Windowing;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;
using Microsoft.UI.Xaml.Media.Imaging;
using Windows.ApplicationModel.DataTransfer;
using Windows.Storage.Pickers;
using Windows.Storage.Streams;
using Windows.System;

namespace RustyPreview;

public sealed partial class MainWindow
{
    private enum Section { Scan, Edit, Pages, Text, Export }
    private const double ScanBreakpoint = 690;
    private static readonly string[] Filters = ["Color", "Grayscale", "Document", "Black & white"];
    private readonly Grid scanner = new();
    private Grid panes = new();
    private readonly Panel fileActions = RustyUi.Toolbar();
    private Button export = new();
    private readonly ContentControl toolbar = new() { HorizontalContentAlignment = HorizontalAlignment.Stretch };
    private readonly Grid preview = new();
    private readonly Image scanImage = new() { Stretch = Stretch.Uniform };
    private readonly Canvas guides = new() { Background = new SolidColorBrush(Colors.Transparent), Visibility = Visibility.Collapsed };
    private readonly StackPanel options = new() { Spacing = 10 };
    private readonly ScrollViewer scroll = new() { Padding = new Thickness(14, 12, 18, 12), HorizontalContentAlignment = HorizontalAlignment.Stretch };
    private readonly ProgressBar progress = new() { IsIndeterminate = true, Width = 104, VerticalAlignment = VerticalAlignment.Center };
    private readonly TextBlock message = new() { TextTrimming = TextTrimming.CharacterEllipsis, VerticalAlignment = VerticalAlignment.Center };
    private readonly DispatcherTimer cameraClock = new() { Interval = TimeSpan.FromMilliseconds(160) };
    private readonly List<(string Name, string Tag)> languages = [("Windows default", "")];
    private readonly List<BitmapImage> thumbnails = [];
    private readonly TextBox transcription = new() { AcceptsReturn = true, TextWrapping = TextWrapping.Wrap, MinHeight = 185, MaxLength = 524288,
        Header = "Page text", PlaceholderText = "Read this page or enter its text here." };
    private Action? refreshTextCount;
    private Grid? slot;
    private Grid activity = new();
    private Button cancel = new();
    private FrameworkElement? empty;
    private Section section;
    private JsonElement state;
    private BitmapImage? resultImage, sourceImage;
    private bool busy, live, readingFrame, autoCrop = true, showSource, textChanged, searchedCameras;
    private int cameraGeneration, defaultFilter, languageIndex, deviceIndex;
    private string[] cameras = [];
    private string outputName = "Scan";
    private int outputFormat, paperIndex;
    private bool currentOnly;
    private double marginMm = 6, qualityValue = 90, dpiValue = 300;
    private string[] lastIssues = [];

    private bool HasPages => state.ValueKind == JsonValueKind.Object && state.GetProperty("pages").GetArrayLength() > 0;
    private JsonElement Pages => state.GetProperty("pages");
    private JsonElement Active => state.GetProperty("page");
    private int Position => state.GetProperty("index").GetInt32();
    private int PageCount => HasPages ? Pages.GetArrayLength() : 0;
    private bool HasChanges => textChanged || pendingCrops.Count > 0 || HasPages && state.GetProperty("dirty").GetBoolean();

    private static StackPanel Strip(params UIElement[] items)
    {
        var row = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 8 };
        foreach (var item in items) row.Children.Add(item);
        return row;
    }

    private static TextBlock Detail(string text)
    {
        var detail = Caption(text);
        detail.TextWrapping = TextWrapping.Wrap;
        detail.TextTrimming = TextTrimming.None;
        return detail;
    }

    private void Add(params UIElement[] items)
    {
        foreach (var item in items) options.Children.Add(item);
    }

    private void FitTools(double width)
    {
        bool text = HasPages && section == Section.Text;
        bool stacked = width is > 0 and < ScanBreakpoint;
        var rail = panes.ColumnDefinitions[1];
        rail.MinWidth = stacked ? 0 : 322;
        rail.MaxWidth = stacked ? double.PositiveInfinity : text ? 680 : 414;
        rail.Width = new GridLength(text ? 1.5 : 1, GridUnitType.Star);
        panes.RowDefinitions[1].Height = stacked ? new GridLength(text ? 1.15 : .85, GridUnitType.Star) : new GridLength(0);
    }

    private void BuildPages()
    {
        ReceivePathsAsync = ImportPathsAsync;
        Root.AllowDrop = true;
        Root.DragOver += (_, args) =>
        {
            if (!args.DataView.Contains(StandardDataFormats.StorageItems)) return;
            args.AcceptedOperation = busy ? DataPackageOperation.None : DataPackageOperation.Copy;
            args.Handled = true;
        };
        Root.Drop += async (_, args) =>
        {
            if (!args.DataView.Contains(StandardDataFormats.StorageItems)) return;
            args.Handled = true;
            var data = args.DataView;
            await GuardAsync(async () => await ImportPathsAsync((await data.GetStorageItemsAsync()).Select(p => p.Path).ToArray()));
        };
        CanClosePreviewAsync = async () =>
        {
            if (busy) return false;
            if (live)
            {
                await StopCameraAsync();
                RenderScanner();
            }
            return await ConfirmClearAsync();
        };
        scanner.RowDefinitions.Add(new() { Height = GridLength.Auto });
        scanner.RowDefinitions.Add(new() { Height = GridLength.Auto });
        scanner.RowDefinitions.Add(new());
        toolbar.Margin = new Thickness(0, 0, 0, 10);
        cancel = ActionButton("Cancel", async () =>
        {
            await CallAsync(new { op = "cancel" });
            message.Text = "Stopping at the next processing boundary…";
        });
        AutomationProperties.SetName(progress, "Processing scan");
        activity = Row(progress, message, cancel);
        activity.Visibility = Visibility.Collapsed;
        activity.Margin = new Thickness(0, 0, 0, 8);
        Grid.SetRow(activity, 1);
        preview.Children.Add(scanImage);
        preview.Children.Add(guides);
        AutomationProperties.SetName(scanImage, "Current scan or live camera preview");
        ConfigureScanCanvas();
        var frame = RustyUi.Inset(viewport);
        frame.Padding = new Thickness(6);
        scroll.Content = options;
        scroll.SizeChanged += (_, args) => transcription.Height = Math.Clamp(args.NewSize.Height - 270, 185, 660);
        var controls = Card(scroll);
        controls.Padding = new Thickness(0);
        panes = RustyUi.Pair(frame, controls, ScanBreakpoint, 1.8);
        panes.RowDefinitions[0].Height = new GridLength(1, GridUnitType.Star);
        panes.SizeChanged += (_, args) => FitTools(args.NewSize.Width);
        Grid.SetRow(panes, 2);
        scanner.Children.Add(toolbar);
        scanner.Children.Add(activity);
        scanner.Children.Add(panes);
        transcription.TextChanged += (_, _) =>
        {
            if (!HasPages || section != Section.Text) return;
            textChanged = transcription.Text.ReplaceLineEndings("\n") != Active.GetProperty("text").GetString();
            refreshTextCount?.Invoke();
        };
        cameraClock.Tick += async (_, _) => await GuardAsync(UpdateFrameAsync);
        AppWindow.Changed += async (window, _) =>
        {
            if (live && (!window.IsVisible || window.Presenter is OverlappedPresenter { State: OverlappedPresenterState.Minimized }))
                await GuardAsync(async () => { await StopCameraAsync(); RenderScanner(); });
        };

        export = ActionButton("Export", () => { GoTo((int)Section.Export); return Task.CompletedTask; }, true);
        fileActions.Children.Add(ActionButton("Import photos…", ImportPhotosAsync));
        fileActions.Children.Add(ActionButton("New scan", ClearAsync));
        fileActions.Children.Add(export);

        void Register(Section next, string title, string glyph)
        {
            var host = new Grid();
            AddPage(title, glyph, host, async () =>
            {
                slot?.Children.Clear();
                slot = host;
                slot.Children.Add(scanner);
                section = next;
                scroll.ChangeView(null, 0, null);
                if (next != Section.Scan && live) await StopCameraAsync();
                if (!busy) await PerformAsync("Preparing pages…", () => Task.CompletedTask);
            }, fileActions);
        }
        Register(Section.Scan, "Scan", "\uE722");
        Register(Section.Edit, "Edit & crop", "\uE7A8");
        Register(Section.Pages, "Pages", "\uE8A5");
        Register(Section.Text, "Text", "\uE8A4");
        Register(Section.Export, "Export", "\uE749");
        AddAccelerator(VirtualKey.O, VirtualKeyModifiers.Control, async () => await GuardAsync(ImportPhotosAsync));
        AddAccelerator(VirtualKey.S, VirtualKeyModifiers.Control, () => GoTo((int)Section.Export));
        Root.KeyDown += ScanKeyDown;
    }

    private async Task PerformAsync(string status, Func<Task> work)
    {
        if (busy) return;
        busy = true;
        scroll.IsEnabled = false;
        toolbar.IsEnabled = false;
        guides.IsHitTestVisible = false;
        message.Text = status;
        activity.Visibility = Visibility.Visible;
        cancel.Visibility = Visibility.Collapsed;
        try
        {
            await FlushTextAsync();
            await work();
            if (section is Section.Pages or Section.Export && HasPages && thumbnails.Count == 0)
            {
                var images = await CallAsync(new { op = "thumbnails" });
                var decoded = new List<BitmapImage>();
                foreach (var image in images.EnumerateArray()) decoded.Add(await DecodeAsync(image));
                thumbnails.AddRange(decoded);
            }
            RenderScanner();
        }
        finally
        {
            activity.Visibility = Visibility.Collapsed;
            scroll.IsEnabled = true;
            toolbar.IsEnabled = true;
            guides.IsHitTestVisible = true;
            busy = false;
        }
    }

    private async Task FlushTextAsync(bool reviewed = false)
    {
        if (!HasPages || !reviewed && !textChanged) return;
        state = await CallAsync(new { op = "text", text = transcription.Text.ReplaceLineEndings("\n") });
        textChanged = false;
    }

    private static async Task<BitmapImage> DecodeAsync(JsonElement data)
    {
        using var stream = new InMemoryRandomAccessStream();
        using (var writer = new DataWriter(stream))
        {
            writer.WriteBytes(data.GetBytesFromBase64());
            await writer.StoreAsync();
            writer.DetachStream();
        }
        stream.Seek(0);
        var image = new BitmapImage();
        await image.SetSourceAsync(stream);
        return image;
    }

    private async Task LoadViewAsync(object request, bool invalidate = true)
    {
        var view = await CallAsync(request);
        state = view.GetProperty("state").Clone();
        if (invalidate) thumbnails.Clear();
        resultImage = HasPages ? await DecodeAsync(view.GetProperty("result")) : null;
        sourceImage = HasPages ? await DecodeAsync(view.GetProperty("source")) : null;
        transcription.Text = HasPages ? Active.GetProperty("text").GetString() ?? "" : "";
        textChanged = false;
    }

    private Task ChangeAsync(object request, bool source = false, bool invalidate = true) =>
        PerformAsync("Updating scan…", async () =>
        {
            await LoadViewAsync(request, invalidate);
            showSource = source;
        });

    private async Task ProcessAsync(object request, bool importing = false)
    {
        int before = PageCount;
        var response = await CallAsync(request);
        cancel.Visibility = Visibility.Visible;
        while (response.GetProperty("busy").GetBoolean())
        {
            await Task.Delay(180);
            response = await CallAsync(new { op = "progress" });
            if (response.TryGetProperty("message", out var status) && status.ValueKind == JsonValueKind.String)
                message.Text = status.GetString() ?? "";
        }
        cancel.Visibility = Visibility.Collapsed;
        bool failed = response.GetProperty("failed").GetBoolean();
        bool cancelled = response.GetProperty("cancelled").GetBoolean();
        if (!failed && !cancelled) await LoadViewAsync(new { op = "view" }, importing);
        if (importing && PageCount > before)
        {
            showSource = true;
            GoTo((int)Section.Edit);
        }
        lastIssues = response.GetProperty("issues").EnumerateArray().Select(i => i.GetString() ?? "").ToArray();
        string summary = (cancelled ? "Stopped. " : "") + response.GetProperty("message").GetString();
        if (lastIssues.Length > 0) summary += $" {lastIssues.Length} issue(s): {lastIssues[0]}";
        Notify(summary, failed && !cancelled ? InfoBarSeverity.Error : cancelled || lastIssues.Length > 0 ? InfoBarSeverity.Warning : InfoBarSeverity.Success);
    }

    private Task ImportPhotosAsync() => PerformAsync("Reading photos…", async () =>
    {
        if (live)
        {
            await StopCameraAsync();
            RenderScanner();
        }
        var picker = new FileOpenPicker();
        WinRT.Interop.InitializeWithWindow.Initialize(picker, Hwnd);
        foreach (string extension in new[] { ".jpg", ".jpeg", ".jfif", ".png", ".bmp", ".tif", ".tiff", ".webp", ".heic", ".heif" })
            picker.FileTypeFilter.Add(extension);
        var photos = await picker.PickMultipleFilesAsync();
        if (photos.Count > 0)
            await AddPhotosAsync(photos.Select(p => p.Path).ToArray());
    });

    private Task ImportPathsAsync(string[] paths)
    {
        if (busy) throw new InvalidOperationException("Finish the current task before importing photos.");
        return PerformAsync("Reviewing photos…", () => AddPhotosAsync(paths));
    }

    private async Task AddPhotosAsync(string[] paths)
    {
        if (live)
        {
            await StopCameraAsync();
            RenderScanner();
        }
        await ProcessAsync(new { op = "import", paths, auto = autoCrop, filter = defaultFilter }, true);
    }

    private async Task<bool> ConfirmClearAsync() => !HasChanges || await ConfirmAsync(
        "Discard this scan?", "Pages and text only live in memory. Unexported work will be lost.", "Discard");

    private Task ClearAsync() => PerformAsync("Clearing scan…", async () =>
    {
        await StopCameraAsync();
        if (!await ConfirmClearAsync()) return;
        await LoadViewAsync(new { op = "clear" });
        pendingCrops.Clear();
        lastIssues = [];
        GoTo((int)Section.Scan);
    });

    private void RenderScanner()
    {
        refreshTextCount = null;
        options.Children.Clear();
        ResetCanvas();
        FitTools(panes.ActualWidth);
        fileActions.Visibility = toolbar.Visibility = ShowIf(HasPages || live);
        export.Visibility = ShowIf(HasPages && !live && section != Section.Export);
        if (empty != null) preview.Children.Remove(empty);
        empty = null;
        if (!live) scanImage.Source = resultImage;
        if (lastIssues.Length > 0)
            Add(new Expander { Header = $"{lastIssues.Length} issue(s) · last task", HorizontalAlignment = HorizontalAlignment.Stretch,
                Content = new ScrollViewer { MaxHeight = 180, Content = Detail(string.Join("\n\n", lastIssues)) } });
        if (!HasPages || live)
        {
            toolbar.Content = live
                ? Row(RustyUi.Badge("Live"), RustyUi.Cell(cameras.ElementAtOrDefault(deviceIndex) ?? "Camera"), Caption("Video only"))
                : null;
            if (!live)
            {
                var import = ActionButton("Import photos…", ImportPhotosAsync, true);
                import.HorizontalAlignment = HorizontalAlignment.Center;
                ToolTipService.SetToolTip(import, "Import photos (Ctrl+O)");
                empty = new ScrollViewer
                {
                    VerticalContentAlignment = VerticalAlignment.Center, HorizontalContentAlignment = HorizontalAlignment.Center,
                    Content = new StackPanel
                    {
                        MaxWidth = 418, Padding = new Thickness(12), Spacing = 14,
                        Children =
                        {
                            RustyUi.Empty("\uE8B9", "Drop photos here", "Scan up to 48 photos, 80 MiB each and 120 MP per scan. Originals stay unchanged."),
                            import
                        }
                    }
                };
                preview.Children.Add(empty);
            }
            BuildScan();
            return;
        }
        var back = IconButton("\uE76B", "Previous page");
        var next = IconButton("\uE76C", "Next page");
        back.IsEnabled = Position > 0;
        next.IsEnabled = Position < PageCount - 1;
        back.Click += async (_, _) => await GuardAsync(() => SelectPageAsync(Position - 1));
        next.Click += async (_, _) => await GuardAsync(() => SelectPageAsync(Position + 1));
        var page = Pages[Position];
        var title = new StackPanel
        {
            Children =
            {
                RustyUi.Cell(page.GetProperty("name").GetString() ?? ""),
                RustyUi.Cell($"{page.GetProperty("width")} × {page.GetProperty("height")} px · {page.GetProperty("finish")}", muted: true)
            }
        };
        var draft = RustyUi.Badge("Crop draft");
        draft.Visibility = ShowIf(pendingCrops.ContainsKey(Position));
        var label = RustyUi.Cells((title, 1), (draft, 1));
        label.ColumnDefinitions[1].Width = GridLength.Auto;
        var position = RustyUi.Cell($"{Position + 1} / {PageCount}", numeric: true);
        AutomationProperties.SetName(position, $"Page {Position + 1} of {PageCount}");
        var zoomControls = ScanZoomControls();
        var commands = RustyUi.Toolbar(Strip(back, position, next), zoomControls);
        commands.HorizontalAlignment = HorizontalAlignment.Right;
        toolbar.Content = RustyUi.Pair(label, commands, 668, .85);
        switch (section)
        {
            case Section.Scan: BuildScan(); break;
            case Section.Edit: BuildAdjustments(zoomControls, draft); break;
            case Section.Pages: BuildSequence(); break;
            case Section.Text: BuildText(); break;
            case Section.Export: BuildExport(); break;
        }
    }

    private Task SelectPageAsync(int index) => ChangeAsync(new { op = "select", index }, showSource, false);

    private void BuildScan()
    {
        if (live)
        {
            var capture = ActionButton("Capture", CaptureAsync, true);
            ToolTipService.SetToolTip(capture, "Capture this page (Space)");
            Add(Heading("Frame one sheet"), RustyUi.Toolbar(capture, ActionButton("Stop camera", () => PerformAsync("Stopping camera…", StopCameraAsync))),
                Detail("Press Space to capture. This stops the camera and adds the displayed frame to your scan."));
            return;
        }
        if (section != Section.Scan && !HasPages)
        {
            var task = section switch
            {
                Section.Edit => "Set the crop corners, straighten the page or change the finish.",
                Section.Text => "Recognize and proofread text alongside the image.",
                Section.Pages => "Review thumbnails and arrange the pages for export.",
                _ => "Save the scan as PDF, images or UTF-8 text."
            };
            Add(Heading("Add a page first"), Detail(task), ActionButton("Scan with a camera", () => { GoTo((int)Section.Scan); return Task.CompletedTask; }));
            return;
        }
        var filter = new ComboBox { Header = "Default finish", ItemsSource = Filters, SelectedIndex = defaultFilter, HorizontalAlignment = HorizontalAlignment.Stretch };
        filter.SelectionChanged += (_, _) => { if (filter.SelectedIndex >= 0) defaultFilter = filter.SelectedIndex; };
        var automatic = new CheckBox { Content = "Detect page edges", IsChecked = autoCrop };
        automatic.Click += (_, _) => autoCrop = automatic.IsChecked == true;
        Add(Heading("New pages"), filter, automatic, Detail("Use a contrasting background and check the corners before exporting. If a photo fails, none of that selection is added."));
        if (HasPages) Add(Detail("Up to 48 photos · 80 MiB each · 120 MP per scan."));
        if (HasPages) Add(ActionButton("Resume editing", () => { GoTo((int)Section.Edit); return Task.CompletedTask; }));
        Add(Heading("Camera"),
            Detail("Finding devices doesn’t start a camera. Capture uses video only."),
            ActionButton(searchedCameras ? "Refresh cameras" : "Find cameras", () => PerformAsync("Finding cameras…", async () =>
            {
                var devices = await CallAsync(new { op = "cameras" });
                cameras = devices.EnumerateArray().Select(d => d.GetString() ?? "Camera").ToArray();
                deviceIndex = 0;
                searchedCameras = true;
            })));
        if (cameras.Length == 0)
        {
            if (searchedCameras) Add(Detail("No color cameras found. Connect or enable a camera and refresh the list."));
            return;
        }
        var camera = new ComboBox { Header = "Color camera", ItemsSource = cameras, SelectedIndex = deviceIndex, HorizontalAlignment = HorizontalAlignment.Stretch };
        camera.SelectionChanged += (_, _) => deviceIndex = camera.SelectedIndex;
        Add(camera, ActionButton("Start camera", () => PerformAsync("Connecting camera…", async () =>
        {
            await CallAsync(new { op = "start", index = deviceIndex });
            live = true;
            if (section != Section.Scan || !AppWindow.IsVisible || AppWindow.Presenter is OverlappedPresenter { State: OverlappedPresenterState.Minimized })
            {
                await StopCameraAsync();
                return;
            }
            scanImage.Source = null;
            cameraClock.Start();
        }), true));
    }

    private async Task StopCameraAsync()
    {
        if (!live) return;
        live = false;
        cameraGeneration++;
        cameraClock.Stop();
        scanImage.Source = resultImage;
        await CallAsync(new { op = "stop" });
    }

    private async Task UpdateFrameAsync()
    {
        if (!live || busy || readingFrame) return;
        int generation = cameraGeneration;
        readingFrame = true;
        try
        {
            var frame = await CallAsync(new { op = "frame" });
            if (frame.TryGetProperty("image", out var image))
            {
                var bitmap = await DecodeAsync(image);
                if (live && generation == cameraGeneration) scanImage.Source = bitmap;
            }
        }
        catch
        {
            if (live && generation == cameraGeneration)
            {
                await StopCameraAsync();
                RenderScanner();
                throw;
            }
        }
        finally { readingFrame = false; }
    }

    private Task CaptureAsync() => PerformAsync("Capturing page…", async () =>
    {
        try { await LoadViewAsync(new { op = "capture", auto = autoCrop, filter = defaultFilter }); }
        finally
        {
            await StopCameraAsync();
            RenderScanner();
        }
        showSource = true;
        GoTo((int)Section.Edit);
    });
}
