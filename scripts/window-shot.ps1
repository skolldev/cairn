# Saves what one process's window shows, without its title bar and scaled to logical pixels, so that
# a position in the picture is a position scripts/drive.py can click. The window can be covered.
# Usage: window-shot.ps1 -ProcessId <id> -Out <file.png> [-Full]   (-Full keeps physical pixels)
param([Parameter(Mandatory)][int]$ProcessId, [Parameter(Mandatory)][string]$Out, [switch]$Full)
$ErrorActionPreference = 'Stop'
Add-Type -ReferencedAssemblies System.Drawing @"
using System; using System.Drawing; using System.Drawing.Drawing2D; using System.Runtime.InteropServices;
public class WindowShot {
  [DllImport("user32.dll")] static extern bool PrintWindow(IntPtr h, IntPtr dc, uint f);
  [DllImport("user32.dll")] static extern bool GetClientRect(IntPtr h, out RECT r);
  [DllImport("user32.dll")] static extern uint GetDpiForWindow(IntPtr h);
  [DllImport("user32.dll")] static extern IntPtr SetThreadDpiAwarenessContext(IntPtr v);
  public struct RECT { public int L, T, R, B; }
  public static string Take(IntPtr h, string path, bool full) {
    SetThreadDpiAwarenessContext(new IntPtr(-4));
    RECT r; GetClientRect(h, out r);
    float scale = GetDpiForWindow(h) / 96f;
    using (var b = new Bitmap(r.R, r.B)) {
      using (var g = Graphics.FromImage(b)) { var dc = g.GetHdc(); PrintWindow(h, dc, 3); g.ReleaseHdc(dc); }
      if (full) { b.Save(path); return r.R + "x" + r.B + " at " + scale; }
      using (var s = new Bitmap((int)(r.R / scale), (int)(r.B / scale))) {
        using (var g = Graphics.FromImage(s)) { g.InterpolationMode = InterpolationMode.HighQualityBicubic; g.DrawImage(b, 0, 0, s.Width, s.Height); }
        s.Save(path); return s.Width + "x" + s.Height;
      }
    }
  }
}
"@
$process = Get-Process -Id $ProcessId
[WindowShot]::Take($process.MainWindowHandle, $Out, $Full)
