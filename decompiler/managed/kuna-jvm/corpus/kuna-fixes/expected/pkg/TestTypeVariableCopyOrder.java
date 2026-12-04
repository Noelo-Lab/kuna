package pkg;

public abstract class TestTypeVariableCopyOrder<X extends Number & Comparable<X>> {
   abstract X make(int var1);

   abstract X minus(X var1, X var2);

   public int order(X var1, boolean var2) {
      X var3 = this.make(1);
      X var4 = this.make(2);
      if (var2) {
         X var5 = var3;
         var3 = var4;
         var4 = var5;
      }

      var3 = this.minus(var1, var3);
      return var3.compareTo(var4) + var1.compareTo(var4);
   }
}
