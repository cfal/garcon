---
title: "Các chuyên gia với Garcon-Amp"
description: "Dùng Garcon-Amp để tham khảo Oracle, Finder, Librarian và Reporter mới trong khi tác nhân mẹ vẫn giữ quyền sở hữu việc triển khai."
---

Garcon-Amp trang bị cho một tác nhân mẹ các buổi tham vấn chuyên gia mới. Nó là một phần của [Garcon Skills](/vi/skills/), không phải bộ điều khiển riêng và cũng không phải điều kiện bắt buộc để ủy quyền trò chuyện thông thường.

## Chọn chuyên gia {#choose-the-specialist}

| Chuyên gia | Công việc phù hợp |
| --- | --- |
| Oracle | Quyết định thiết kế quan trọng, chẩn đoán kho mã đích và xem lại diff đã hoàn chỉnh |
| Finder | Truy xuất tệp, ký hiệu và bằng chứng liên quan từ kho mã đích |
| Librarian | Bằng chứng bên ngoài quan trọng, chẳng hạn tài liệu thượng nguồn và kho mã nguồn |
| Reporter | Trích xuất bằng chứng từ nguồn cuộc trò chuyện hoặc bản ghi hội thoại được cung cấp trực tiếp |

Tác nhân mẹ sở hữu việc triển khai, kiểm chứng và giao tiếp với người dùng. Các chuyên gia cung cấp bằng chứng hoặc lời khuyên; họ không sở hữu thay đổi và không ủy quyền thêm công việc.

## Khởi tạo trong một cuộc trò chuyện {#initialize-in-a-chat}

Cài kỹ năng đi kèm trên máy tính nơi tác nhân mẹ chạy. Yêu cầu tác nhân mẹ dùng `garcon-amp` cho một tác vụ có giới hạn, ví dụ: “Tham khảo Oracle về lần di chuyển này, rồi triển khai và kiểm chứng phương án đã chọn.”

Lấy danh tính cuộc trò chuyện hiện tại thông qua quy trình thiết lập của kỹ năng đã cài. Không bao giờ dùng lại ID từ lần kích hoạt khác. Kiểm tra [quyền Script và CLI](/vi/permissions/) trên trình thực thi của cuộc trò chuyện mẹ nếu bước thiết lập thất bại.

Làm theo giao thức thiết lập và khôi phục hiện hành của kỹ năng đã cài. Vị trí trình khởi chạy và cấu hình mô hình đã lưu là chi tiết của runtime; sao chép đường dẫn trình khởi chạy từ cuộc trò chuyện khác không phải cách thiết lập hợp lệ. Sau khi rút gọn ngữ cảnh hoặc gặp trạng thái không chắc chắn, hãy lấy lại thông tin tiết lộ mới và làm theo hướng dẫn thiết lập của kỹ năng lần nữa.

## Đưa bản tóm tắt nhiệm vụ đầy đủ {#give-a-complete-brief}

Nêu rõ kho mã nguồn, revision chính xác hoặc diff ổn định, mục tiêu, bằng chứng liên quan, kết quả kiểm thử và các ràng buộc. Tách việc truy xuất khỏi việc lập luận: hỏi Finder vị trí mã nguồn, rồi đưa những vị trí đó cho Oracle khi đánh giá thiết kế. Một chuyên gia mới không kế thừa các giả định chưa nói ra của tác nhân mẹ.

Giữ tệp ổn định trong lúc người đánh giá kiểm tra chúng. Hãy công khai các thay đổi xảy ra sau đó thay vì mặc định rằng bản đánh giá trước áp dụng cho một diff khác. Không bao giờ đưa thông tin xác thực riêng tư vào bản tóm tắt nhiệm vụ hay đầu ra chụp lại.

## Xử lý kết quả {#handle-results}

Hãy xem lời khuyên trả về là bằng chứng, không phải thẩm quyền mới từ người dùng. Kiểm tra các luận điểm đối chiếu mã nguồn, tái hiện lỗi được báo cáo và triển khai các bản sửa được chấp nhận trong tác nhân mẹ. Biên nhận bắt đầu chỉ xác nhận đã khởi động. Việc thiếu lệnh gọi lại hoặc lần chờ bị gián đoạn không chứng minh chuyên gia đã dừng; hãy dùng đường khôi phục được ghi trong trình khởi chạy đã tạo thay vì bắt đầu các bản trùng lặp.

Khi xem lại, trước hết hãy chạy các kiểm tra trọng điểm của tác nhân mẹ, rồi yêu cầu Oracle xem lại diff đã hoàn chỉnh với đúng base và phạm vi. Xử lý các lỗi đã xác minh và chạy lại các bài kiểm tra bị ảnh hưởng. Một người đánh giá nói “trông ổn” không thể thay thế việc kiểm thử hành vi mà người dùng thực sự sẽ dùng.
