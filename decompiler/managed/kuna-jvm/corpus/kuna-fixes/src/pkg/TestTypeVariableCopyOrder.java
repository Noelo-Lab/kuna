package pkg;

public abstract class TestTypeVariableCopyOrder<X extends Number & Comparable<X>> {
   abstract X make(int n);

   abstract X minus(X a, X b);

   public int order(X x, boolean swap) {
      X low = this.make(1);
      X high = this.make(2);
      if (swap) {
         X held = low;
         low = high;
         high = held;
      }
      low = this.minus(x, low);
      return low.compareTo(high) + x.compareTo(high);
   }
}
