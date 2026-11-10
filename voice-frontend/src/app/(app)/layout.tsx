import { MeProvider } from "@/components/account/me-provider";
import { BillingBanner, SuspendedBanner } from "@/components/account/suspended-banner";
import { AppSidebar } from "@/components/app-sidebar";
import { CallStrip, DeskToggle, DialButton, IncomingOffer } from "@/components/desk/desk-bar";
import { DeskProvider } from "@/components/desk/desk-provider";
import { ThemeToggle } from "@/components/theme-provider";
import { Separator } from "@/components/ui/separator";
import { SidebarInset, SidebarProvider, SidebarTrigger } from "@/components/ui/sidebar";
import { NewCallButton } from "@/components/new-call-button";

export default function AppLayout({ children }: LayoutProps<"/">) {
  return (
    <MeProvider>
      <DeskProvider>
        <SidebarProvider>
          <AppSidebar />
          <SidebarInset className="min-w-0">
            <header className="sticky top-0 z-10 flex h-14 shrink-0 items-center gap-2 border-b bg-background/95 px-4 backdrop-blur">
              <SidebarTrigger className="-ml-1" />
              <Separator orientation="vertical" className="mr-2 data-[orientation=vertical]:h-4" />
              <div className="flex-1" />
              <DeskToggle />
              <DialButton />
              <NewCallButton />
              <ThemeToggle />
            </header>
            <main className="mx-auto w-full min-w-0 max-w-7xl flex-1 p-4 md:p-6">
              <SuspendedBanner />
              <BillingBanner />
              {children}
            </main>
          </SidebarInset>
        </SidebarProvider>
        <IncomingOffer />
        <CallStrip />
      </DeskProvider>
    </MeProvider>
  );
}
