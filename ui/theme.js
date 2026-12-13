(function(){
  const r=document.documentElement;
  function apply(){
    let t=localStorage.getItem('sf-theme')||'system';
    if(t==='system') t=matchMedia('(prefers-color-scheme: dark)').matches?'dark':'light';
    r.dataset.theme=t;
    const a=localStorage.getItem('sf-accent'); if(a) r.style.setProperty('--accent',a);
  }
  apply(); window.addEventListener('storage',apply);
  window.sfApplyTheme=apply;
})();
