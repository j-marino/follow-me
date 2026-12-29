#include <windows.h>
#include <stdio.h>
static HDC mem; static HBITMAP bmp; static int down, lx, ly; static FILE *logf; static RECT area={0,0,780,620};
static void clear(HWND h){FillRect(mem,&area,(HBRUSH)GetStockObject(WHITE_BRUSH));InvalidateRect(h,0,0);if(logf)fprintf(logf,"clear\n"),fflush(logf);}
static LRESULT CALLBACK proc(HWND h,UINT m,WPARAM w,LPARAM l){int x=(short)LOWORD(l),y=(short)HIWORD(l);
 switch(m){
 case WM_CREATE:{HDC d=GetDC(h);mem=CreateCompatibleDC(d);bmp=CreateCompatibleBitmap(d,780,620);SelectObject(mem,bmp);ReleaseDC(h,d);SelectObject(mem,CreatePen(PS_SOLID,3,RGB(200,40,40)));clear(h);return 0;}
 case WM_LBUTTONDOWN:down=1;lx=x;ly=y;SetCapture(h);fprintf(logf,"down %d %d\n",x,y);fflush(logf);return 0;
 case WM_LBUTTONUP:down=0;ReleaseCapture();fprintf(logf,"up %d %d\n",x,y);fflush(logf);return 0;
 case WM_RBUTTONDOWN:clear(h);return 0;
 case WM_MOUSEMOVE:if(down){MoveToEx(mem,lx,ly,0);LineTo(mem,x,y);lx=x;ly=y;RECT r={0,0,780,620};InvalidateRect(h,&r,0);fprintf(logf,"draw %d %d\n",x,y);fflush(logf);}return 0;
 case WM_PAINT:{PAINTSTRUCT p;HDC d=BeginPaint(h,&p);BitBlt(d,0,0,780,620,mem,0,0,SRCCOPY);EndPaint(h,&p);return 0;}
 case WM_KEYDOWN:case WM_SYSKEYDOWN:fprintf(logf,"key down %u\n",(unsigned)w);fflush(logf);break;
 case WM_KEYUP:case WM_SYSKEYUP:fprintf(logf,"key up %u\n",(unsigned)w);fflush(logf);break;
 case WM_XBUTTONDOWN:fprintf(logf,"xbutton down %u\n",(unsigned)HIWORD(w));fflush(logf);return TRUE;
 case WM_MBUTTONDOWN:fprintf(logf,"middle down\n");fflush(logf);return 0;
 case WM_DESTROY:PostQuitMessage(0);return 0;}
 return DefWindowProcA(h,m,w,l);}
int WINAPI WinMain(HINSTANCE i,HINSTANCE p,LPSTR c,int n){logf=fopen("C:\\canvas.log","w");WNDCLASSA k={0};k.lpfnWndProc=proc;k.hInstance=i;k.lpszClassName="canvas";k.hCursor=LoadCursor(0,IDC_CROSS);RegisterClassA(&k);
 HWND h=CreateWindowA("canvas","Test canvas",WS_OVERLAPPEDWINDOW|WS_VISIBLE,1125,30,790,650,0,0,i,0);MSG m;while(GetMessageA(&m,0,0,0)>0){TranslateMessage(&m);DispatchMessageA(&m);}return 0;}
