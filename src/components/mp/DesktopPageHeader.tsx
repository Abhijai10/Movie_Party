import { ArrowLeft } from "lucide-react";
import { backLinkClass,decorativeBackdropClass,desktopHeaderClass } from "./classTokens";
import { SilkBackground } from "./SilkBackground";
import { StatusIndicator } from "./StatusIndicator";
export function DesktopBackButton({onBack,testId}:{onBack:()=>void;testId:string}){
 return <button type="button" onClick={onBack} className={backLinkClass} data-testid={testId}><ArrowLeft className="w-4 h-4" strokeWidth={1.6}/> Back</button>;
}
export function DesktopPageHeader({onBack,testId}:{onBack:()=>void;testId:string}){
 return <>
  <div className={decorativeBackdropClass}><SilkBackground variant="calm"/></div>
  <header className={desktopHeaderClass}>
   <DesktopBackButton onBack={onBack} testId={testId}/>
   <StatusIndicator state="sync" label="Strict Sync"/>
  </header>
 </>;
}
