using Microsoft.UI;
using Microsoft.UI.Input;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Input;
using Microsoft.UI.Xaml.Media;
using Microsoft.UI.Xaml.Shapes;
using Windows.Foundation;
using Windows.System;
using Windows.UI.Core;

namespace RustyPreview;

public sealed partial class MainWindow
{
    private readonly ScrollViewer viewport = new()
    {
        HorizontalScrollMode = ScrollMode.Enabled, HorizontalScrollBarVisibility = ScrollBarVisibility.Auto,
        VerticalScrollBarVisibility = ScrollBarVisibility.Auto
    };
    private double zoom = 1;
    private Action? showZoom;
    private Action? drawSelection, switchView;
    private Action<int>? chooseCorner;
    private Action<int, int>? nudgeCorner;
    private Func<Point, int>? findCorner;
    private Action<Point, bool>? placeCorner;
    private uint? cropPointer;
    private Point? loupe;
    private bool invalidCrop;

    private void ConfigureScanCanvas()
    {
        viewport.Content = preview;
        viewport.SizeChanged += (_, _) => SizeCanvas();
        preview.SizeChanged += (_, _) => drawSelection?.Invoke();
        AutomationProperties.SetName(guides, "Drag a corner, or use 1 to 4 to select and arrow keys to adjust");
        guides.PointerPressed += (_, args) =>
        {
            if (busy || cropPointer != null || findCorner == null) return;
            var point = args.GetCurrentPoint(guides);
            if (!point.Properties.IsLeftButtonPressed) return;
            int handle = findCorner(point.Position);
            if (handle < 0)
            {
                if (!SourceBounds().Contains(point.Position)) return;
                placeCorner?.Invoke(point.Position, true);
                args.Handled = true;
                return;
            }
            if (!guides.CapturePointer(args.Pointer)) return;
            cropPointer = args.Pointer.PointerId;
            chooseCorner?.Invoke(handle);
            args.Handled = true;
        };
        guides.PointerMoved += (_, args) =>
        {
            if (busy || cropPointer != args.Pointer.PointerId) return;
            placeCorner?.Invoke(args.GetCurrentPoint(guides).Position, false);
            args.Handled = true;
        };
        guides.PointerReleased += (_, args) =>
        {
            if (cropPointer == args.Pointer.PointerId) guides.ReleasePointerCapture(args.Pointer);
        };
        guides.PointerCaptureLost += (_, _) =>
        {
            cropPointer = null;
            loupe = null;
            drawSelection?.Invoke();
        };

        uint? mouse = null;
        Point start = default;
        scanImage.PointerPressed += (_, args) =>
        {
            var point = args.GetCurrentPoint(viewport);
            if (busy || zoom <= 1 || !point.Properties.IsLeftButtonPressed || mouse != null || !scanImage.CapturePointer(args.Pointer)) return;
            mouse = args.Pointer.PointerId;
            start = new Point(point.Position.X + viewport.HorizontalOffset, point.Position.Y + viewport.VerticalOffset);
        };
        scanImage.PointerMoved += (_, args) =>
        {
            if (mouse != args.Pointer.PointerId) return;
            var point = args.GetCurrentPoint(viewport).Position;
            viewport.ChangeView(Math.Max(0, start.X - point.X), Math.Max(0, start.Y - point.Y), null, true);
        };
        scanImage.PointerReleased += (_, args) =>
        {
            if (mouse == args.Pointer.PointerId) scanImage.ReleasePointerCapture(args.Pointer);
        };
        scanImage.PointerCaptureLost += (_, _) => mouse = null;
        scanImage.DoubleTapped += (_, _) =>
        {
            if (!busy && HasPages && !live && guides.Visibility != Visibility.Visible)
                ZoomScan(zoom > 1 ? 1 : 2.5);
        };
    }

    private void ResetCanvas()
    {
        proofVersion++;
        guides.ReleasePointerCaptures();
        scanImage.ReleasePointerCaptures();
        cropPointer = null;
        loupe = null;
        invalidCrop = false;
        drawSelection = switchView = showZoom = null;
        nudgeCorner = null;
        chooseCorner = null;
        findCorner = null;
        placeCorner = null;
        guides.Children.Clear();
        guides.Visibility = Visibility.Collapsed;
        ZoomScan(1);
    }

    private void SizeCanvas()
    {
        if (viewport.ActualWidth <= 0 || viewport.ActualHeight <= 0) return;
        preview.Width = viewport.ActualWidth * zoom;
        preview.Height = viewport.ActualHeight * zoom;
    }

    private void ZoomScan(double scale)
    {
        var old = zoom;
        zoom = Math.Clamp(scale, 1, 5);
        showZoom?.Invoke();
        SizeCanvas();
        if (old == zoom) return;
        double x = (viewport.HorizontalOffset + viewport.ActualWidth / 2) * zoom / old - viewport.ActualWidth / 2;
        double y = (viewport.VerticalOffset + viewport.ActualHeight / 2) * zoom / old - viewport.ActualHeight / 2;
        DispatcherQueue.TryEnqueue(() => viewport.ChangeView(zoom == 1 ? 0 : Math.Max(0, x), zoom == 1 ? 0 : Math.Max(0, y), null, true));
    }

    private StackPanel ScanZoomControls()
    {
        var less = IconButton("\uE71F", "Zoom out");
        var fit = IconButton("\uE9A6", "Fit scan");
        var more = IconButton("\uE8A3", "Zoom in");
        var amount = RustyUi.Cell("", numeric: true);
        amount.MinWidth = 48;
        ToolTipService.SetToolTip(amount, "Zoom relative to fit scan");
        showZoom = () =>
        {
            amount.Text = $"{zoom:P0}";
            less.IsEnabled = fit.IsEnabled = zoom > 1;
            more.IsEnabled = zoom < 5;
        };
        showZoom();
        less.Click += (_, _) => ZoomScan(zoom / 1.25);
        fit.Click += (_, _) => ZoomScan(1);
        more.Click += (_, _) => ZoomScan(zoom * 1.25);
        return Strip(less, amount, fit, more);
    }

    private static bool ValidCrop(double[][] q)
    {
        double Cross(int i, int j, int k) => (q[j][0] - q[i][0]) * (q[k][1] - q[i][1])
            - (q[j][1] - q[i][1]) * (q[k][0] - q[i][0]);
        if (Cross(0, 1, 2) + Cross(0, 2, 3) <= .016) return false;
        for (int i = 0; i < 4; i++)
        {
            int next = (i + 1) % 4;
            if (Cross(i, next, (i + 2) % 4) <= .001 ||
                Math.Pow(q[i][0] - q[next][0], 2) + Math.Pow(q[i][1] - q[next][1], 2) <= .018 * .018) return false;
        }
        return true;
    }

    private void DrawCrop(double[][] quad, int active)
    {
        guides.Children.Clear();
        if (!showSource || sourceImage == null) return;
        var r = SourceBounds();
        if (r.Width <= 0 || r.Height <= 0) return;
        var points = new PointCollection();
        foreach (var p in quad) points.Add(new Point(r.Left + r.Width * p[0], r.Top + r.Height * p[1]));
        Point[] edges = [new(r.Left, r.Top), new(r.Right, r.Top), new(r.Right, r.Bottom), new(r.Left, r.Bottom)];
        var border = new SolidColorBrush(invalidCrop ? Colors.OrangeRed : Colors.DodgerBlue);
        var shade = new SolidColorBrush(Windows.UI.Color.FromArgb(115, 0, 0, 0));
        for (int i = 0; i < 4; i++)
        {
            int next = (i + 1) % 4;
            guides.Children.Add(new Polygon
            {
                Points = new PointCollection { edges[i], edges[next], points[next], points[i] }, Fill = shade, IsHitTestVisible = false
            });
        }
        guides.Children.Add(new Polygon { Points = points, Stroke = border, StrokeThickness = 2.5, IsHitTestVisible = false });
        for (int i = 0; i < 4; i++)
        {
            var marker = new Border
            {
                Width = 26, Height = 26, CornerRadius = new CornerRadius(13), IsHitTestVisible = false,
                Background = new SolidColorBrush(active == i ? Colors.Gold : Colors.White),
                BorderBrush = border, BorderThickness = new Thickness(2),
                Child = new TextBlock { Text = (i + 1).ToString(), Foreground = new SolidColorBrush(Colors.Black),
                    HorizontalAlignment = HorizontalAlignment.Center, VerticalAlignment = VerticalAlignment.Center }
            };
            Canvas.SetLeft(marker, points[i].X - 13);
            Canvas.SetTop(marker, points[i].Y - 13);
            guides.Children.Add(marker);
        }
        if (loupe is not Point focus) return;
        double side = Math.Min(132, Math.Min(preview.ActualWidth / 2, preview.ActualHeight) - 16);
        if (side < 56) return;
        var lens = new Canvas
        {
            Width = side, Height = side, IsHitTestVisible = false, Background = new SolidColorBrush(Colors.Black),
            Clip = new RectangleGeometry { Rect = new Rect(0, 0, side, side) }
        };
        var detail = new Image { Source = sourceImage, Width = r.Width * 3.5, Height = r.Height * 3.5, Stretch = Stretch.Fill };
        Canvas.SetLeft(detail, side / 2 - focus.X * detail.Width);
        Canvas.SetTop(detail, side / 2 - focus.Y * detail.Height);
        lens.Children.Add(detail);
        lens.Children.Add(new Line { X2 = side, Y1 = side / 2, Y2 = side / 2, Stroke = border, StrokeThickness = 1 });
        lens.Children.Add(new Line { Y2 = side, X1 = side / 2, X2 = side / 2, Stroke = border, StrokeThickness = 1 });
        lens.Children.Add(new Rectangle { Width = side, Height = side, Stroke = border, StrokeThickness = 3 });
        Canvas.SetLeft(lens, focus.X < .5 ? preview.ActualWidth - side - 8 : 8);
        Canvas.SetTop(lens, 8);
        guides.Children.Add(lens);
    }

    private async void ScanKeyDown(object sender, KeyRoutedEventArgs args)
    {
        if (busy || FocusManager.GetFocusedElement(Root.XamlRoot) is TextBox or NumberBox or ComboBox or Slider) return;
        static bool Down(VirtualKey key) => InputKeyboardSource.GetKeyStateForCurrentThread(key).HasFlag(CoreVirtualKeyStates.Down);
        bool control = Down(VirtualKey.Control), alt = Down(VirtualKey.Menu);
        if (live && section == Section.Scan && args.Key == VirtualKey.Space && !readingFrame && scanImage.Source != null && !control && !alt)
        {
            args.Handled = true;
            await GuardAsync(CaptureAsync);
            return;
        }
        if (!HasPages || live || section is Section.Text or Section.Export) return;
        bool edit = section == Section.Edit;
        Func<Task>? work = (control, alt, args.Key) switch
        {
            (false, false, VirtualKey.PageUp) when Position > 0 => () => SelectPageAsync(Position - 1),
            (false, false, VirtualKey.PageDown) when Position + 1 < PageCount => () => SelectPageAsync(Position + 1),
            (false, true, VirtualKey.Up) when section == Section.Pages && Position > 0 => () => ReorderAsync(Position, Position - 1),
            (false, true, VirtualKey.Down) when section == Section.Pages && Position + 1 < PageCount => () => ReorderAsync(Position, Position + 1),
            (false, false, VirtualKey.Delete) when section == Section.Pages => RemovePageAsync,
            (true, false, VirtualKey.Z) when edit => UndoCropAsync,
            (false, false, VirtualKey.R) when edit => () => AdjustSavedAsync(new { op = "rotate", clockwise = true }),
            _ => null
        };
        if (work != null)
        {
            args.Handled = true;
            await GuardAsync(work);
            return;
        }
        if (!edit || control || alt) return;
        int step = Down(VirtualKey.Shift) ? 10 : 1;
        switch (args.Key)
        {
            case VirtualKey.V: switchView?.Invoke(); break;
            case >= VirtualKey.Number1 and <= VirtualKey.Number4 when showSource: chooseCorner?.Invoke(args.Key - VirtualKey.Number1); break;
            case VirtualKey.Left when showSource: nudgeCorner?.Invoke(-step, 0); break;
            case VirtualKey.Right when showSource: nudgeCorner?.Invoke(step, 0); break;
            case VirtualKey.Up when showSource: nudgeCorner?.Invoke(0, -step); break;
            case VirtualKey.Down when showSource: nudgeCorner?.Invoke(0, step); break;
            default: return;
        }
        args.Handled = true;
    }
}
