param([string]$Keys='',[int]$Wait=15,[string]$Prefix='shot',[int]$Count=3,[int]$Gap=1500,[string]$Exe='target\release\jinjo-hyakki-window.exe',[string]$ArgsLine='',[string]$Out='target\art-sheets')
Add-Type -AssemblyName System.Windows.Forms,System.Drawing
Add-Type @"
using System;using System.Runtime.InteropServices;
public class W{[DllImport("user32.dll")]public static extern bool SetProcessDPIAware();[DllImport("user32.dll")]public static extern bool GetClientRect(IntPtr h,out R r);[DllImport("user32.dll")]public static extern bool ClientToScreen(IntPtr h,ref P p);[DllImport("user32.dll")]public static extern bool SetForegroundWindow(IntPtr h);[DllImport("user32.dll")]public static extern IntPtr GetForegroundWindow();[DllImport("user32.dll")]public static extern bool PrintWindow(IntPtr h,IntPtr dc,uint f);[DllImport("user32.dll")]public static extern bool PostMessage(IntPtr h,uint m,IntPtr w,IntPtr l);public struct R{public int l,t,r,b;}public struct P{public int x,y;}}
"@
[void][W]::SetProcessDPIAware()
[void](New-Item -ItemType Directory -Force $Out); $Out=(Resolve-Path $Out).Path
$a=@{FilePath=$Exe;PassThru=$true;NoNewWindow=$true;RedirectStandardError="$Out\$Prefix.err"}
if($ArgsLine){$a.ArgumentList=$ArgsLine}
$p=Start-Process @a
try{
 $t=[Diagnostics.Stopwatch]::StartNew()
 while($t.Elapsed.TotalSeconds -lt 40 -and -not $p.HasExited){$p.Refresh();if($p.MainWindowHandle -ne 0){break};Start-Sleep -Milliseconds 100}
 $h=$p.MainWindowHandle; Start-Sleep -Milliseconds 1200; 
 for($i=0;$i -lt $Count;$i++){
  $seq=$Keys.Split(","); foreach($c in $seq[[Math]::Min($i,$seq.Length-1)].ToUpper().ToCharArray()){[void][W]::PostMessage($h,0x100,[IntPtr][int]$c,[IntPtr]1);Start-Sleep -Milliseconds 25;[void][W]::PostMessage($h,0x101,[IntPtr][int]$c,[IntPtr]0xC0000001L)}
  Start-Sleep -Milliseconds $Gap
  $r=New-Object W+R;[void][W]::GetClientRect($h,[ref]$r)
  $b=New-Object Drawing.Bitmap $r.r,$r.b;$g=[Drawing.Graphics]::FromImage($b);$dc=$g.GetHdc();[void][W]::PrintWindow($h,$dc,3);$g.ReleaseHdc($dc)
  $b.Save("$Out\$Prefix$i.png");"$($r.r)x$($r.b)"
 }
 $p.Refresh();"cpu $($p.TotalProcessorTime.TotalSeconds) rss $([int]($p.WorkingSet64/1MB))MB"
}finally{if(-not $p.HasExited){$p.Kill()}}
Get-Content "$Out\$Prefix.err"
