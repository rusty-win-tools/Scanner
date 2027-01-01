using System.Text.Json;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Controls.Primitives;
using Microsoft.UI.Xaml.Media;
using Windows.ApplicationModel.DataTransfer;
using Windows.Foundation;

namespace RustyPreview;

public sealed partial class MainWindow
{
    private sealed record CropEdit(double[][] Quad, int Filter, int Brightness, int Contrast, int Detail, double Angle)
    {
        public object Request(bool preview) => new
        {
            op = "adjust", preview, quad = Quad, filter = Filter, brightness = Brightness, contrast = Contrast, detail = Detail, angle = Angle
        };
    }

    private readonly Dictionary<int, CropEdit> pendingCrops = [];
    private int proofVersion;

    private Rect SourceBounds()
    {
        if (sourceImage == null) return new Rect();
        var scale = Math.Min(preview.ActualWidth / sourceImage.PixelWidth, preview.ActualHeight / sourceImage.PixelHeight);
        double width = sourceImage.PixelWidth * scale, height = sourceImage.PixelHeight * scale;
        return new Rect((preview.ActualWidth - width) / 2, (preview.ActualHeight - height) / 2, width, height);
    }

    private static StackPanel Adjustment(Slider slider)
    {
        var title = slider.Header?.ToString() ?? "";
        slider.Header = null;
        AutomationProperties.SetName(slider, title);
        string Reading() => slider.Value.ToString(slider.StepFrequency < 1 ? "0.0" : "0");
        var value = RustyUi.Cell(Reading(), numeric: true);
        slider.ValueChanged += (_, _) => value.Text = Reading();
        return new StackPanel { Children = { RustyUi.Cells((RustyUi.Cell(title), 3), (value, 1)), slider } };
    }

    private void BuildAdjustments(FrameworkElement zoomControls, Border draftBadge)
    {
        static double[][] Points(JsonElement data) => data.EnumerateArray().Select(q => new[] { q[0].GetDouble(), q[1].GetDouble() }).ToArray();
        int index = Position;
        pendingCrops.TryGetValue(index, out var draft);
        var quad = draft?.Quad.ToArray() ?? Points(Active.GetProperty("quad"));
        var filter = new ComboBox { Header = "Finish", ItemsSource = Filters, SelectedIndex = draft?.Filter ?? Active.GetProperty("filter").GetInt32(),
            HorizontalAlignment = HorizontalAlignment.Stretch };
        Slider Setting(string header, string key, double min, double max, double? pending, double step = 1) =>
            new() { Header = header, Minimum = min, Maximum = max, StepFrequency = step, Value = pending ?? Active.GetProperty(key).GetDouble() };
        var angle = Setting("Straighten (degrees)", "angle", -15, 15, draft?.Angle, .1);
        var brightness = Setting("Brightness", "brightness", -70, 70, draft?.Brightness);
        var contrast = Setting("Contrast", "contrast", -60, 100, draft?.Contrast);
        var ink = Setting("Ink threshold", "detail", 1, 60, draft?.Detail);
        var contrastField = Adjustment(contrast);
        var inkField = Adjustment(ink);
        var status = Detail("");
        var apply = ActionButton("Apply crop & finish", () => PerformAsync("Applying changes…", async () =>
        {
            if (!pendingCrops.TryGetValue(index, out var edit)) return;
            await LoadViewAsync(edit.Request(false));
            pendingCrops.Remove(index);
            showSource = false;
        }), true);
        var undo = ActionButton(draft == null ? "Undo" : "Discard draft", UndoCropAsync);
        undo.IsEnabled = draft != null || Active.GetProperty("undo").GetBoolean();
        apply.IsEnabled = draft != null;
        void Proof()
        {
            int version = ++proofVersion;
            if (showSource || !pendingCrops.TryGetValue(index, out var edit)) return;
            status.Text = "Updating preview…";
            _ = GuardAsync(async () =>
            {
                await Task.Delay(200);
                if (version != proofVersion) return;
                var bitmap = await DecodeAsync(await CallAsync(edit.Request(true)));
                if (version != proofVersion) return;
                scanImage.Source = bitmap;
                status.Text = "Draft preview · apply before export or recognition.";
            });
        }
        void UpdateFilter()
        {
            contrastField.Visibility = ShowIf(filter.SelectedIndex != 3);
            inkField.Visibility = ShowIf(filter.SelectedIndex == 3);
        }
        void Changed()
        {
            if (filter.SelectedIndex < 0) return;
            pendingCrops[index] = new(quad.ToArray(), filter.SelectedIndex, (int)brightness.Value, (int)contrast.Value, (int)ink.Value, angle.Value);
            undo.Content = "Discard draft";
            draftBadge.Visibility = Visibility.Visible;
            apply.IsEnabled = undo.IsEnabled = true;
            status.Text = "Draft · switch to Result to preview or apply to keep.";
            Proof();
        }
        filter.SelectionChanged += (_, _) => { UpdateFilter(); Changed(); };
        foreach (var setting in new[] { angle, brightness, contrast, ink }) setting.ValueChanged += (_, _) => Changed();
        UpdateFilter();
        var select = new ComboBox
        {
            Header = "Corner to reposition", ItemsSource = new[] { "1 · Top left", "2 · Top right", "3 · Bottom right", "4 · Bottom left" },
            SelectedIndex = 0, HorizontalAlignment = HorizontalAlignment.Stretch
        };
        var crop = new StackPanel { Spacing = 8 };
        var cropFrame = RustyUi.Inset(crop);
        var xPosition = RustyUi.Cell("", numeric: true);
        var yPosition = RustyUi.Cell("", numeric: true);
        var cropWarning = Detail("Keep corners clockwise and apart. Last valid crop retained.");
        cropWarning.Visibility = Visibility.Collapsed;
        int width = Pages[index].GetProperty("width").GetInt32(), height = Pages[index].GetProperty("height").GetInt32();
        Task SetQuad(double[][] next)
        {
            quad = next;
            invalidCrop = false;
            loupe = null;
            Changed();
            drawSelection?.Invoke();
            return Task.CompletedTask;
        }
        var auto = ActionButton("Auto crop", () => SetQuad(Points(Active.GetProperty("autoQuad"))));
        auto.IsEnabled = Active.GetProperty("detected").GetBoolean();
        crop.Children.Add(select);
        crop.Children.Add(RustyUi.Cells((Caption("X"), .28), (xPosition, 1), (Caption("Y"), .28), (yPosition, 1)));
        crop.Children.Add(cropWarning);
        crop.Children.Add(RustyUi.Toolbar(auto, ActionButton("Full frame", () => SetQuad([[0,0],[1,0],[1,1],[0,1]]))));
        crop.Children.Add(Detail("Drag to magnify an edge or click to set a corner. Keys 1–4 select; arrows move one pixel, Shift moves ten."));
        drawSelection = () =>
        {
            if (select.SelectedIndex < 0) return;
            var p = quad[select.SelectedIndex];
            xPosition.Text = $"{p[0] * width:F0} px";
            yPosition.Text = $"{p[1] * height:F0} px";
            cropWarning.Visibility = ShowIf(invalidCrop);
            DrawCrop(quad, select.SelectedIndex);
        };
        select.SelectionChanged += (_, _) =>
        {
            invalidCrop = false;
            loupe = null;
            drawSelection?.Invoke();
        };
        chooseCorner = i =>
        {
            select.SelectedIndex = i;
            loupe = new Point(quad[i][0], quad[i][1]);
            drawSelection?.Invoke();
        };
        findCorner = p =>
        {
            var r = SourceBounds();
            return Array.FindIndex(quad, c => Math.Abs(p.X - r.Left - r.Width * c[0]) <= 18 && Math.Abs(p.Y - r.Top - r.Height * c[1]) <= 18);
        };
        void Reposition(double x, double y, bool advance)
        {
            int i = select.SelectedIndex;
            if (i < 0) return;
            x = Math.Clamp(x, 0, 1);
            y = Math.Clamp(y, 0, 1);
            loupe = new Point(x, y);
            var previous = quad[i];
            quad[i] = [x, y];
            invalidCrop = !ValidCrop(quad);
            if (invalidCrop) quad[i] = previous;
            else
            {
                if (previous[0] != x || previous[1] != y) Changed();
                if (advance) select.SelectedIndex = (i + 1) % 4;
            }
            drawSelection?.Invoke();
        }
        placeCorner = (p, advance) =>
        {
            var r = SourceBounds();
            if (r.Width > 0 && r.Height > 0) Reposition((p.X - r.Left) / r.Width, (p.Y - r.Top) / r.Height, advance);
        };
        nudgeCorner = (dx, dy) =>
        {
            if (select.SelectedIndex < 0) return;
            var p = quad[select.SelectedIndex];
            Reposition(p[0] + (double)dx / width, p[1] + (double)dy / height, false);
        };
        var corners = new ToggleButton { Content = "Corners", HorizontalAlignment = HorizontalAlignment.Stretch };
        var result = new ToggleButton { Content = "Result", HorizontalAlignment = HorizontalAlignment.Stretch };
        ToolTipService.SetToolTip(corners, "Adjust corners (V)");
        ToolTipService.SetToolTip(result, "Preview result (V)");
        corners.Click += (_, _) => ShowImage(true);
        result.Click += (_, _) => ShowImage(false);
        void ShowImage(bool source)
        {
            ZoomScan(1);
            showSource = source;
            corners.IsChecked = source;
            result.IsChecked = !source;
            scanImage.Source = source ? sourceImage : resultImage;
            guides.Visibility = cropFrame.Visibility = ShowIf(source);
            zoomControls.Visibility = ShowIf(!source);
            status.Text = pendingCrops.ContainsKey(index) ? "Draft · switch to Result to preview or apply to keep." : "Edits never change the original photo.";
            drawSelection?.Invoke();
            Proof();
        }
        switchView = () => ShowImage(!showSource);
        ShowImage(showSource);
        ToolTipService.SetToolTip(undo, "Undo or discard draft (Ctrl+Z)");
        Add(RustyUi.Cells((corners, 1), (result, 1)), status, RustyUi.Toolbar(apply, undo), cropFrame,
            filter, Adjustment(brightness), contrastField, inkField, Adjustment(angle),
            RustyUi.Toolbar(ActionButton("Rotate left", () => AdjustSavedAsync(new { op = "rotate", clockwise = false })),
                ActionButton("Rotate right", () => AdjustSavedAsync(new { op = "rotate", clockwise = true }))),
            RustyUi.Toolbar(ActionButton("Level text", () => AdjustSavedAsync(new { op = "level" })), ActionButton("Reset", () => AdjustSavedAsync(new { op = "reset" }))));
    }

    private Task AdjustSavedAsync(object command)
    {
        if (pendingCrops.ContainsKey(Position)) throw new InvalidOperationException("Apply or discard this crop draft first.");
        return ChangeAsync(command);
    }

    private Task UndoCropAsync()
    {
        if (!pendingCrops.Remove(Position))
            return Active.GetProperty("undo").GetBoolean() ? ChangeAsync(new { op = "undo" }) : Task.CompletedTask;
        RenderScanner();
        return Task.CompletedTask;
    }

    private Task ReorderAsync(int from, int target) => PerformAsync("Moving page…", async () =>
    {
        var drafts = Enumerable.Range(0, PageCount).Select(i => pendingCrops.GetValueOrDefault(i)).ToList();
        await LoadViewAsync(new { op = "move", from, target });
        var moved = drafts[from];
        drafts.RemoveAt(from);
        drafts.Insert(target, moved);
        pendingCrops.Clear();
        for (int i = 0; i < drafts.Count; i++)
            if (drafts[i] is { } edit) pendingCrops[i] = edit;
    });

    private Task RemovePageAsync() => PerformAsync("Removing page…", async () =>
    {
        if (!await ConfirmAsync($"Remove page {Position + 1}?", "This discards its edits and text, but does not change source photos.", "Remove")) return;
        int removed = Position;
        await LoadViewAsync(new { op = "remove" });
        pendingCrops.Remove(removed);
        foreach (var item in pendingCrops.Where(p => p.Key > removed).OrderBy(p => p.Key).ToArray())
        {
            pendingCrops.Remove(item.Key);
            pendingCrops[item.Key - 1] = item.Value;
        }
    });

    private ListView PageList(bool reorder)
    {
        var list = new ListView { MaxHeight = reorder ? 354 : 192, IsItemClickEnabled = true,
            CanReorderItems = reorder, CanDragItems = reorder, AllowDrop = reorder, ItemContainerStyle = StyleFor("ResultItem") };
        AutomationProperties.SetName(list, "Scanned pages in export order");
        for (int i = 0; i < PageCount; i++)
        {
            var page = Pages[i];
            string status = pendingCrops.ContainsKey(i) ? "Crop draft" : page.GetProperty("stale").GetBoolean() ? "Review text" : page.GetProperty("hasText").GetBoolean() ? "Text ready" : "Image";
            var name = page.GetProperty("name").GetString() ?? "";
            string summary = $"{page.GetProperty("finish")} · {status}";
            var detail = new StackPanel { Spacing = 4, VerticalAlignment = VerticalAlignment.Center,
                Children = { RustyUi.Cell(name), Detail(summary) } };
            var thumbnail = new Image { Source = thumbnails.ElementAtOrDefault(i), Width = 48, Height = 58, Stretch = Stretch.Uniform };
            var row = Row(thumbnail, detail, RustyUi.Cell($"{i + 1}", numeric: true));
            row.Tag = i;
            AutomationProperties.SetName(row, $"Page {i + 1}, {name}, {summary}");
            list.Items.Add(row);
        }
        list.SelectedIndex = Position;
        list.ItemClick += async (_, args) =>
        {
            if (args.ClickedItem is FrameworkElement { Tag: int index } && index != Position)
                await GuardAsync(() => SelectPageAsync(index));
        };
        list.DoubleTapped += (_, _) => GoTo((int)Section.Edit);
        if (reorder) list.DragItemsCompleted += async (_, args) =>
        {
            if (args.Items.FirstOrDefault() is not FrameworkElement { Tag: int from } row) return;
            int target = list.Items.IndexOf(row);
            if (target >= 0 && from != target) await GuardAsync(() => ReorderAsync(from, target));
        };
        list.Loaded += (_, _) => { if (list.SelectedItem != null) list.ScrollIntoView(list.SelectedItem); };
        return list;
    }

    private void BuildSequence()
    {
        var up = ActionButton("Move up", () => ReorderAsync(Position, Position - 1));
        var down = ActionButton("Move down", () => ReorderAsync(Position, Position + 1));
        up.IsEnabled = Position > 0;
        down.IsEnabled = Position + 1 < PageCount;
        Add(Row(Heading("Export order"), new Grid(), RustyUi.Badge(PageCount == 1 ? "1 page" : $"{PageCount} pages")),
            Detail("Drag a thumbnail or use Alt+Up or Alt+Down to move it."), PageList(true), RustyUi.Toolbar(up, down),
            RustyUi.Toolbar(ActionButton("Edit page", () => { GoTo((int)Section.Edit); return Task.CompletedTask; }, true),
                ActionButton("Add scan", () => { GoTo((int)Section.Scan); return Task.CompletedTask; }),
                ActionButton("Remove", RemovePageAsync)));
    }

    private void ShowDraftReminder()
    {
        if (pendingCrops.Count == 0) return;
        int index = pendingCrops.ContainsKey(Position) ? Position : pendingCrops.Keys.Min();
        Add(Detail("Apply or discard crop drafts before recognizing or exporting the affected pages."),
            ActionButton($"Review draft · page {index + 1}", async () =>
            {
                if (Position != index) await SelectPageAsync(index);
                GoTo((int)Section.Edit);
            }));
    }

    private void CheckDrafts(bool all)
    {
        if (all ? pendingCrops.Count > 0 : pendingCrops.ContainsKey(Position))
            throw new InvalidOperationException("Review pending crop drafts on the selected pages first.");
    }

    private void BuildText()
    {
        ShowDraftReminder();
        var language = new ComboBox
        {
            Header = "OCR language", ItemsSource = languages.Select(p => p.Name).ToArray(),
            SelectedIndex = languageIndex, HorizontalAlignment = HorizontalAlignment.Stretch
        };
        language.SelectionChanged += (_, _) => { if (language.SelectedIndex >= 0) languageIndex = language.SelectedIndex; };
        var installed = ActionButton("List languages", () => PerformAsync("Checking OCR languages…", async () =>
        {
            var list = await CallAsync(new { op = "languages" });
            languages.RemoveRange(1, languages.Count - 1);
            languages.AddRange(list.EnumerateArray().Select(v => (v[0].GetString() ?? "", v[1].GetString() ?? "")));
            languageIndex = 0;
        }));
        installed.VerticalAlignment = VerticalAlignment.Bottom;
        ToolTipService.SetToolTip(installed, "List installed OCR languages");
        var choice = RustyUi.Cells((language, 1), (installed, 1));
        choice.ColumnDefinitions[1].Width = GridLength.Auto;
        var otherPages = Pages.EnumerateArray().Where((_, i) => i != Position).Count(page => page.GetProperty("hasText").GetBoolean());
        var coverage = RustyUi.Cell("", numeric: true, muted: true);
        refreshTextCount = () => coverage.Text = $"{otherPages + (transcription.Text.Length > 0 ? 1 : 0)} / {PageCount} with text";
        refreshTextCount();
        Add(Row(Heading("Local OCR"), new Grid(), coverage), choice,
            RustyUi.Toolbar(ActionButton("Read page", () => ReadAsync(false), true), ActionButton("Read all", () => ReadAsync(true))));
        if (Pages[Position].GetProperty("stale").GetBoolean())
            Add(Detail("The image changed after recognition. Check this text against the new image."),
                ActionButton("Mark checked", () => PerformAsync("Updating text…", () => FlushTextAsync(true))));
        Add(transcription, Detail("Edit and proofread here. Text stays with its page in memory; export it separately as UTF-8."),
            RustyUi.Toolbar(ActionButton("Copy page text", () =>
            {
                if (transcription.Text.Length == 0) throw new InvalidOperationException("There is no text to copy.");
                var data = new DataPackage();
                data.SetText(transcription.Text);
                Clipboard.SetContent(data);
                Notify("Page text copied.", InfoBarSeverity.Success);
                return Task.CompletedTask;
            }), ActionButton("Export text", () =>
            {
                outputFormat = 3;
                GoTo((int)Section.Export);
                return Task.CompletedTask;
            })));
    }

    private Task ReadAsync(bool all) => PerformAsync("Reading text…", async () =>
    {
        CheckDrafts(all);
        var replace = Pages.EnumerateArray().Where((_, i) => all || i == Position).Any(p => p.GetProperty("hasText").GetBoolean());
        if (replace && !await ConfirmAsync("Replace existing text?", "Recognition replaces text on successfully read pages, including manual corrections.", "Replace")) return;
        await ProcessAsync(new { op = "read", all, language = languages[languageIndex].Tag, replace });
    });

    private void BuildExport()
    {
        ShowDraftReminder();
        var name = new TextBox { Header = "New base name (no extension)", Text = outputName, MaxLength = 96 };
        name.TextChanged += (_, _) => outputName = name.Text;
        var scope = new CheckBox { Content = "Current page only", IsChecked = currentOnly, VerticalAlignment = VerticalAlignment.Bottom };
        var format = new ComboBox { Header = "File type", ItemsSource = new[] { "PDF", "JPEG", "PNG", "Text" }, SelectedIndex = outputFormat,
            HorizontalAlignment = HorizontalAlignment.Stretch };
        var paper = new ComboBox { Header = "Page size", ItemsSource = new[] { "A4", "US Letter", "Actual size at DPI" },
            SelectedIndex = paperIndex, HorizontalAlignment = HorizontalAlignment.Stretch };
        var margin = new NumberBox { Header = "Margin (mm)", Minimum = 0, Maximum = 30, Value = marginMm, MinWidth = 0 };
        var dpi = new NumberBox { Header = "DPI", Minimum = 72, Maximum = 600, Value = dpiValue, MinWidth = 0 };
        var dimensions = RustyUi.Cells((margin, 1), (dpi, 1));
        var quality = new Slider { Header = "JPEG quality", Minimum = 60, Maximum = 98, StepFrequency = 1, Value = qualityValue };
        var qualityField = Adjustment(quality);
        var selection = RustyUi.Cell("", numeric: true, muted: true);
        var description = Detail("");
        void Refresh()
        {
            outputFormat = format.SelectedIndex;
            paperIndex = paper.SelectedIndex;
            selection.Text = currentOnly ? $"Page {Position + 1}" : PageCount == 1 ? "1 page" : $"All {PageCount} pages";
            paper.Visibility = dimensions.Visibility = ShowIf(outputFormat == 0);
            dpi.Visibility = ShowIf(outputFormat == 0 && paperIndex == 2);
            Grid.SetColumnSpan(margin, paperIndex == 2 ? 1 : 2);
            qualityField.Visibility = ShowIf(outputFormat is 0 or 1);
            description.Text = outputFormat switch
            {
                0 => "Image-only PDF with automatic page orientation. Export OCR text separately.",
                3 => "UTF-8 with page breaks. Blank pages remain blank.",
                _ => "One image per selected page, numbered from 001."
            };
        }
        scope.Click += (_, _) => { currentOnly = scope.IsChecked == true; Refresh(); };
        format.SelectionChanged += (_, _) => Refresh();
        paper.SelectionChanged += (_, _) => Refresh();
        margin.ValueChanged += (_, _) => { if (double.IsFinite(margin.Value)) marginMm = margin.Value; };
        dpi.ValueChanged += (_, _) => { if (double.IsFinite(dpi.Value)) dpiValue = dpi.Value; };
        quality.ValueChanged += (_, _) => qualityValue = quality.Value;
        Refresh();
        Add(Row(Heading("Output"), new Grid(), selection), name, RustyUi.Cells((format, 1), (scope, 1.45)),
            description, paper, dimensions, qualityField,
            ActionButton("Choose folder and export…", () => PerformAsync("Preparing export…", async () =>
            {
                bool all = !currentOnly;
                CheckDrafts(all);
                if (outputFormat == 3)
                {
                    int count = Pages.EnumerateArray().Where((_, i) => all || i == Position).Count(p => p.GetProperty("stale").GetBoolean() || !p.GetProperty("hasText").GetBoolean());
                    if (count > 0 && !await ConfirmAsync("Save text without checking?", $"{count} page(s) have blank or potentially outdated text.", "Continue")) return;
                }
                if (await OpenFolderAsync() is not string folder) return;
                await ProcessAsync(new
                {
                    op = "export", folder, name = outputName, all, format = outputFormat, paper = paperIndex,
                    margin = (int)marginMm, dpi = (int)dpiValue, quality = (int)qualityValue
                });
            }), true), Detail("Existing files are never overwritten. Cancelling leaves completed images in the destination."),
            Heading("Page order"), PageList(false));
    }
}
